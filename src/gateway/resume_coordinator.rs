//! `ResumeCoordinator` — boot-scan auto-resume of interrupted agent runs.
//!
//! Cycle 6 of the long-task hardening directive. See
//! `docs/superpowers/specs/2026-05-21-mid-run-trajectory-resume-design.md`.
//!
//! A run is **interrupted** iff its run-marker sequence (every `RunStarted`
//! and `RunFinished` in the log, in `seq` order — see
//! `session::reduction::reduce_disposition`) ends with one or more
//! `RunStarted` events and no `RunFinished` after the last one. This module
//! scans for that shape, repairs the crash boundary (synthetic `ToolError`
//! for each dangling tool call), and re-triggers each surviving candidate.
//! A seed is **unanswered** (§5.2) iff a real `UserMessage` sits after the
//! last `RunFinished` with no `RunStarted` and no `AssistantMessage` after
//! it — the crash landed before the run's own marker. Markers cannot show
//! that shape, so the scan reads the message tail of every Clean candidate
//! and of every marker-less session in the activity window, stamps the
//! message and re-triggers it with no boundary repair (nothing dangled).
//! A message is **lost** (§8.2(b)) iff the engine's `agent_tasks` row for it
//! exists and its session log holds no `UserMessage` since — the crash
//! landed before the seed itself. Nothing can be re-run; the user is told
//! once, in-band, to re-send it (`ResumeCoordinator::adjudicate_orphaned_tasks`).
//!
//! R10-safe: `src/harness/` is untouched. The harness already replays the
//! event log on every `run()`; resume only re-triggers it.

use crate::sync_primitives::Arc;

use std::collections::HashMap;

use tokio::sync::Semaphore;

use crate::capability::{CapabilitySlot, MissingSemantics, SlotStatus};
use crate::config::types::ResumeConfig;
use crate::gateway::agent_instance::{AgentInstance, AgentRegistry};
use crate::gateway::execution_adapter::ExecutionAdapter;
use crate::gateway::execution_engine::{RunRequest, UNATTENDED_KEY};
use crate::gateway::handoff::{
    desktop_key, live_boundary, restore_turn, AdmittedTurn, HandoffError,
};
use crate::session::continuity::policy::{
    automatic_stop, decide, effect_decision, Decision, Disposition, EffectEvidence, HoldReason,
    Readiness, RecoveryInput, RecoveryKind,
};
use crate::session::events::{
    now_ms, EventSeq, HandoffInput, RunHandoff, RunOutcome, SessionEvent, SessionEventRecord,
};
use crate::session::reduction::{
    is_disposition_bearing, reduce_disposition, reduce_recovery_run, reduce_run,
    unanswered_seed_provenance, LogContradiction, RunDisposition, RunReduction,
};
use crate::session::replay::{ReplayInvocation, ReplayPrepare, ReplayPreparer};
use crate::session::service::{SessionError, SessionId};
use crate::session::store::{
    MarkerSlice, ReplayClaimResult, ReplayOutcomeResult, SessionEventStore,
};
use crate::session::ToolExecutionState;

/// `FailsClosed`: `handlers/resume.rs` turns a missing handle into
/// `ResumeOutcome::Unavailable`. Nothing resumes and nothing is harmed — but
/// the setter's own doc below already names the cost in this round's exact
/// words: *"the only symptom would be a rejection, which is indistinguishable
/// from the feature not existing"*. That sentence was written about installing
/// the handle under too narrow a condition; it is equally true of not
/// installing it at all, and until now there was no way to ask which happened.
static GLOBAL_RESUME_COORDINATOR: CapabilitySlot<Arc<ResumeCoordinator>> =
    CapabilitySlot::new("gateway/resume-coordinator", MissingSemantics::FailsClosed);

/// Publish the process-wide coordinator so on-demand resume
/// ([`ResumeCoordinator::resume_session`]) can reach the same instance the boot
/// scan used — same config, same collaborators, same concurrency permit pool.
///
/// **Register this outside any `[resume] enabled` branch.** `enabled` gates the
/// automatic scan, not the explicit request; installing the handle under the
/// narrower condition would make `agent.resume` return "unavailable" on exactly
/// the deployments whose operators turned auto-resume off and therefore need the
/// manual verb most — and the only symptom would be a rejection, which is
/// indistinguishable from the feature not existing.
///
/// Idempotent: a second call is ignored (mirrors
/// [`crate::session::service::set_global_session_service`]).
pub fn set_global_resume_coordinator(coordinator: Arc<ResumeCoordinator>) {
    let _ = GLOBAL_RESUME_COORDINATOR.install(coordinator);
}

/// Record that boot reached this slot and had nothing to install.
///
/// The doc above explains why the handle must not be installed under the
/// narrower `[resume] enabled` condition. This is the other half of the same
/// argument: when the *wider* condition is also unmet, say so, because the only
/// other symptom is an `agent.resume` rejection that reads exactly like the
/// feature not existing. `because` is quoted verbatim to an operator.
pub fn decline_global_resume_coordinator(because: &'static str) {
    GLOBAL_RESUME_COORDINATOR.decline(because);
}

/// The handle above, type-erased for the roster — see
/// [`crate::spend::global_ledger_slot`] for why this shape.
pub(crate) const fn global_resume_coordinator_slot() -> &'static dyn SlotStatus {
    &GLOBAL_RESUME_COORDINATOR
}

/// The process-wide coordinator, if one has been installed. `None` in tests and
/// in any boot path that has no execution adapter to re-trigger runs with.
#[must_use]
pub fn global_resume_coordinator() -> Option<Arc<ResumeCoordinator>> {
    GLOBAL_RESUME_COORDINATOR.get().cloned()
}

/// Summary of one `resume_interrupted_runs` pass — for the boot log line
/// and for tests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ResumeReport {
    /// Sessions inspected that had at least one run marker, plus the
    /// marker-less sessions in the activity window about which something was
    /// decided: an unanswered message found (§5.2), or a tail the pass could
    /// not read or the reducer refused (both filed under `refused`). A
    /// marker-less session whose tail was answered is not counted, because
    /// nothing about it was decided.
    pub scanned: usize,
    /// Interrupted runs successfully re-triggered.
    pub resumed: usize,
    /// Runs closed as `Abandoned` due to a terminal refusal.
    pub abandoned: usize,
    /// Clean sessions and candidates waiting for explicit continuation.
    pub skipped: usize,
    /// Interrupted sessions handed back to the scheduler that owns them
    /// (team dispatcher / cron / heartbeat) instead of being resumed here.
    /// Their crash boundary is repaired and their dangling marker closed on the
    /// way out — see [`has_own_scheduler`].
    pub delegated: usize,
    /// Sessions left alone because somebody else is writing them right now.
    ///
    /// Two producers, one fact. **A resume already in flight**: two
    /// `agent.resume` calls for one session — or one racing the boot scan,
    /// which is spawned while the gateway is already serving — must not both
    /// run `repair_boundary`, because that is a
    /// read-then-append and two winners append **two** synthetic `ToolError`s
    /// for the same `call_id`. Since `harness::agent::prompt` learned to
    /// downgrade an orphaned/duplicate `tool_result` to a plain user note
    /// (7929bbda6) that is no longer a provider rejection — it is text noise:
    /// the model reads the same "outcome unknown" sentence twice, the second
    /// time as prose that no longer references the call it answers.
    ///
    /// **The engine is running it**: a session the engine has a live turn on
    /// gets no append from any arm (`defer_if_running`). For a delegated
    /// session that means neither the repair nor the marker close, because a
    /// `RunFinished` written into the middle of a running turn makes the real
    /// finish land as a `FinishWithoutStart` on a session that is then
    /// permanently mis-read. For an interrupted or unanswered one it also
    /// means no stamp and no retrigger: the live run would otherwise be read
    /// as the open one and resumed a second time. Unlike the first producer
    /// this one is reachable from the boot scan: the dispatcher's own tick, or
    /// a new inbound message, can start a run while the scan is still walking
    /// the list.
    pub busy: usize,
    /// Candidates this pass would not act on, and why. One entry per refusal,
    /// carrying the session so a multi-session boot report names which.
    ///
    /// Not a counter: "something was refused" and "this session's log
    /// contradicts itself at seq 41" are different answers, and the caller
    /// (`status_of`, the CLI receipt, the doctor) needs the second.
    pub refused: Vec<(SessionId, ResumeRefusal)>,
    /// Interrupted candidates left alone because their log's recency is
    /// unknown ([`LogContradiction::ClockAnomaly`]).
    ///
    /// Deliberately neither `resumed` nor `abandoned`: both are decisions
    /// taken on an age, and the age is exactly what this log does not support.
    pub skipped_unknown_age: usize,
    /// REPORT-kind contradictions seen across every candidate this pass
    /// reduced. A magnitude for the boot line — the kinds themselves are named
    /// per session by the `core/session-log` doctor check.
    pub contradictions: usize,
    /// Resumed runs that lost a legacy workspace binding.
    pub degraded: usize,
    /// Interrupted runs held because no settings envelope was recorded.
    pub unsnapshotted: usize,
    /// §8.2(b): lost-input notices written this pass — one per interrupted
    /// Main-lane task row whose seed never reached its session log, so the
    /// user was told to re-send. Rendered by the boot log line only: the
    /// adjudication runs in the boot scan's [`ResumeLaunch::settle`], never
    /// on the per-session `agent.resume` face, whose receipt therefore does
    /// not carry it — a wire field that is 0 on every receipt that route can
    /// produce would read as "checked, none found".
    pub notified: usize,
    /// Dangling tool calls replayed for real this pass by the §S3 pass — a
    /// handler ran and its outcome committed under a claim. Report-internal
    /// like `notified`: the per-session `agent.resume` face repairs the
    /// boundary but never replays, so its receipt does not carry this count.
    ///
    /// Inert (0) until the bin crate wires a `ReplayPreparer` (§S4); even
    /// then, an on-disk `ToolCallRequested` carries no effective input, so
    /// every request is refused and the count stays 0.
    pub replayed: usize,
    /// Receipt-only repairs. Their runs remain open and were not dispatched.
    pub effects_confirmed: usize,
}

impl ResumeReport {
    /// Fold one candidate's part into this total — the boot scan runs its
    /// candidates as separate tasks and sums their reports here.
    ///
    /// Exhaustive destructure, no `..`: a counter added to the report is a
    /// compile error on this line rather than a silent undercount on the boot
    /// log line. `refused` is appended, not summed — it names sessions.
    pub fn absorb(&mut self, other: Self) {
        let Self {
            scanned,
            resumed,
            abandoned,
            skipped,
            delegated,
            busy,
            refused,
            skipped_unknown_age,
            contradictions,
            degraded,
            unsnapshotted,
            notified,
            replayed,
            effects_confirmed,
        } = other;
        self.scanned += scanned;
        self.resumed += resumed;
        self.abandoned += abandoned;
        self.skipped += skipped;
        self.delegated += delegated;
        self.busy += busy;
        self.refused.extend(refused);
        self.skipped_unknown_age += skipped_unknown_age;
        self.contradictions += contradictions;
        self.degraded += degraded;
        self.unsnapshotted += unsnapshotted;
        self.notified += notified;
        self.replayed += replayed;
        self.effects_confirmed += effects_confirmed;
    }
}

/// A launched boot scan — see [`ResumeCoordinator::launch_resume`].
///
/// `pending` is every session the scan will VISIT (a marker group, or an
/// activity-window row asked the §5.2 question), so a caller can hold that
/// session's queued input back until [`settle`](Self::settle); everything
/// else is safe to re-deliver at once. Deliberately OVER-inclusive rather
/// than "the ones a marker-only slice already calls Interrupted": an
/// `Unanswered` verdict is invisible to a marker slice (it is read from a
/// bounded tail inside the task), so a narrower set would release a survivor
/// into a session the scan is about to act on. Scheduler-owned sessions are
/// left out — their queued input is never re-delivered by the boot path.
#[must_use = "dropping a ResumeLaunch aborts every resume it launched; call settle()"]
pub struct ResumeLaunch {
    pub pending: std::collections::HashSet<String>,
    /// Whether the marker scan was actually walked. `false` when resume is
    /// disabled or the marker load failed — then neither `settle` nor the
    /// caller may report a completion, because a "scan finished, scanned = 0"
    /// line after a "scan failed" line reads the failure as an empty result.
    /// Read it BEFORE `settle` consumes the launch.
    pub walked: bool,
    /// One task per candidate, tagged with its candidate ordinal so the
    /// settled report reads in scan order whatever order the tasks finish in.
    tasks: tokio::task::JoinSet<(usize, ResumeReport)>,
    /// Which session each task is deciding, by task id, so a task that did
    /// not complete can be named — its return value (and ordinal) is gone.
    sessions: HashMap<tokio::task::Id, SessionId>,
    /// The coordinator that launched this scan, for the pass `settle` runs
    /// after every candidate has been decided (see
    /// [`ResumeCoordinator::adjudicate_orphaned_tasks`]).
    me: Arc<ResumeCoordinator>,
    report: ResumeReport,
}

impl ResumeLaunch {
    fn spawn_candidate(
        &mut self,
        future: impl std::future::Future<Output = (usize, ResumeReport)> + Send + 'static,
    ) -> tokio::task::AbortHandle {
        #[cfg(test)]
        let future = crate::providers::session_model_handle::carry_test_catalog(future);
        self.tasks.spawn(future)
    }

    /// Wait for every candidate task and fold its part into one report, then
    /// adjudicate the task rows the scan could not see (§8.2(b)).
    pub async fn settle(mut self) -> ResumeReport {
        let mut parts = Vec::new();
        while let Some(joined) = self.tasks.join_next().await {
            match joined {
                Ok(part) => parts.push(part),
                // A candidate whose task panicked (or was cancelled) has an
                // UNKNOWN verdict: its session is left exactly as the crash
                // left it, and it is counted nowhere — the report has no arm
                // for "the scan itself failed on this one", and inventing a
                // count here would read the panic as a decision.
                Err(e) => tracing::warn!(
                    session = ?self.sessions.get(&e.id()),
                    error = %e,
                    "resume: candidate task did not complete; its verdict is unknown"
                ),
            }
        }
        // Candidate order, so `refused` reads like the scan walked.
        parts.sort_by_key(|(ordinal, _)| *ordinal);
        for (_, part) in parts {
            self.report.absorb(part);
        }
        // After every candidate, on purpose: a row whose session the scan
        // just resumed or abandoned reads as "open" or "seeded" here, so the
        // resume arm's verdict is the one the user hears and this pass only
        // stamps the row. Not gated on `walked` — this pass reads each row's
        // own log, not the marker slice the scan may have failed to load.
        self.me.adjudicate_orphaned_tasks(&mut self.report).await;
        if self.walked {
            tracing::info!(
                scanned = self.report.scanned,
                resumed = self.report.resumed,
                abandoned = self.report.abandoned,
                skipped = self.report.skipped,
                delegated = self.report.delegated,
                // The scan fans out but claims one slot per session, so two
                // candidates never collide; a non-zero value is an on-demand
                // `agent.resume` racing the boot scan, which is the collision
                // `in_flight` exists to make harmless and which is worth
                // seeing in the log rather than inferring.
                busy = self.report.busy,
                notified = self.report.notified,
                "resume scan complete"
            );
        }
        self.report
    }
}

/// Why one candidate was not resumed.
///
/// Every arm is a refusal the coordinator *made*, not a state it found: a
/// clean session is `skipped`, a delegated one is `delegated`. This carries
/// only the cases where something was wrong enough to stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeRefusal {
    /// A fresh selection must be authorized on the original interactive path.
    WorkspaceFeedbackRequiresResubmission,
    Policy(HoldReason),
    /// The log was refused ([`LogContradiction::rejects`]) — by the reducer,
    /// or by the store's decoder before the reducer ever saw it
    /// (`UndecodableRecord`). "I do not know what state this run is in" —
    /// never read as clean.
    LogInconsistent(LogContradiction),
    /// The session's agent is not in the registry, so there is nothing to
    /// re-trigger the run on.
    AgentMissing,
    /// The log could not be read, or the repair events could not be appended.
    /// Resuming anyway would hand the model a `tool_use` with no result.
    BoundaryRepairFailed(String),
    WorkspaceUnverified(String),
    /// The repair landed but the run could not be dispatched.
    RetriggerFailed(String),
    /// The stamp did not land, so the retrigger must not happen: a resume
    /// without its intent stamp is exactly the unbounded loop §5.1 closes.
    IntentStampFailed(String),
    /// The message tail past the last `RunFinished` could not be read, so
    /// whether the last user message was answered is unknown (§5.2). Not
    /// [`Self::BoundaryRepairFailed`]: no repair was attempted, and a label
    /// that says one was is the expensive kind of wrong. The reason word is a
    /// pass-through string on the wire — no client switches on reason words —
    /// so it needs no renderer of its own.
    TailReadFailed(String),
    /// Fire-time authority (round 11, N8): the person this session's run acts
    /// for is deactivated or deleted. The detail names that person and which
    /// of the two it is (`principal deactivated — session owner u-bob`).
    ///
    /// Settled for good, and without spending a crash-loop attempt: the
    /// candidate is asked BEFORE the repair and the intent stamp
    /// (`attempt_gate`), and a refusal closes the run once with
    /// `RunFinished { Abandoned }`, so the next boot does not re-ask it. That
    /// settle is also counted under `abandoned` and this detail adds the next
    /// step (send the message again once the account may act); the
    /// conversation itself reads a sentence that names nobody
    /// (`record_refused_settle`). (The `retrigger` backstop can still report
    /// this word for the one case the pre-check cannot see — the person
    /// refused between the pre-check and the retrigger.)
    AuthorityRefused(String),
    /// Fire-time authority could not be established (the users store or the
    /// session row could not be read, ruling R-a). Nothing is written: no
    /// intent stamp, no closer, no abandon. The log is exactly as it was, the
    /// crash-loop count is unchanged, and the next boot or `agent.resume`
    /// asks again — however many times the store stays down.
    AuthorityUnknown(String),
    /// Telecom provenance marker is unrecognised or corrupt, refusing to
    /// resume as ordinary. The marker must be readable to restore the typed
    /// telecom context or prove it was not telecom-originated.
    TelecomProvenanceUnreadable(String),
    /// Telecom provenance marker is Legacy (pre-marker record), cannot prove
    /// the run was not telecom-originated. Restoring as None is unsafe until
    /// legacy records are drained.
    TelecomProvenanceLegacy(String),
}

impl ResumeRefusal {
    /// The stable word this refusal is reported under. Pinned by test to the
    /// variant list so a new arm cannot ship without a word of its own.
    #[must_use]
    pub fn reason(&self) -> &'static str {
        match self {
            Self::WorkspaceFeedbackRequiresResubmission => {
                "workspace_feedback_requires_resubmission"
            }
            Self::Policy(reason) => reason.as_str(),
            Self::LogInconsistent(_) => "log_inconsistent",
            Self::AgentMissing => "agent_missing",
            Self::BoundaryRepairFailed(_) => "boundary_repair_failed",
            Self::WorkspaceUnverified(_) => "workspace_unverified",
            Self::RetriggerFailed(_) => "retrigger_failed",
            Self::IntentStampFailed(_) => "intent_stamp_failed",
            Self::TailReadFailed(_) => "tail_read_failed",
            Self::AuthorityRefused(_) => "authority_refused",
            Self::AuthorityUnknown(_) => "authority_unknown",
            Self::TelecomProvenanceUnreadable(_) => "telecom_provenance_unreadable",
            Self::TelecomProvenanceLegacy(_) => "telecom_provenance_legacy",
        }
    }

    /// The specifics behind [`Self::reason`], for an operator to act on.
    #[must_use]
    pub fn detail(&self) -> String {
        match self {
            Self::WorkspaceFeedbackRequiresResubmission => {
                aleph_i18n::notifications::resume_workspace_feedback(crate::gateway::i18n::delivery_locale())
            }
            Self::Policy(HoldReason::Unverified) => "外部操作可能已经生效。请先核实原操作，继续不会重发。如需另发，请明确确认重复执行的风险。".into(),
            Self::Policy(reason) => reason.as_str().to_string(),
            Self::LogInconsistent(c) => c.to_string(),
            Self::AgentMissing => "the session's agent is not registered".to_string(),
            Self::BoundaryRepairFailed(e)
            | Self::WorkspaceUnverified(e)
            | Self::RetriggerFailed(e)
            | Self::IntentStampFailed(e)
            | Self::TailReadFailed(e)
            | Self::AuthorityRefused(e)
            | Self::AuthorityUnknown(e)
            | Self::TelecomProvenanceUnreadable(e)
            | Self::TelecomProvenanceLegacy(e) => e.clone(),
        }
    }
}

impl std::fmt::Display for ResumeRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.reason(), self.detail())
    }
}

/// `task_type` of a cron-triggered run's session key.
///
/// Pinned to its producer by the source-level guard
/// `tests::the_delegated_task_types_match_their_producers`: the cron executor
/// builds its key from a literal and
/// exports no constant, so the only honest alternative to re-declaring it here
/// is a guard that reads that file. A silent drift here is a resume that
/// double-drives a cron job.
const CRON_TASK_TYPE: &str = "cron";

/// `task_type` of a heartbeat-triggered run's session key. Same provenance and
/// same guard as [`CRON_TASK_TYPE`].
const HEARTBEAT_TASK_TYPE: &str = "heartbeat";

/// True when `key` belongs to a unit that runs its **own** crash recovery.
///
/// The boot resume and these schedulers are two recovery projections of the
/// same state, and running both feeds one unit from two sources: the team
/// dispatcher's `reclaim_orphaned` + `abandon_orphaned_runs` already reclaim
/// every interrupted member run (and now bound how often they may), while cron
/// and heartbeat each decide at boot, by their own carryover rules, whether a
/// missed tick should be made up at all. A generic re-trigger on top of that is
/// not a safety net — it is a second, uncoordinated driver, and the two
/// disagree about *whether the run should happen again* rather than about how.
///
/// Team and timed sessions close abandoned markers on hand-back. Child and
/// ephemeral logs remain intact for their own dispatcher or read-only inspection.
///
/// Team membership is asked of the teams subsystem itself
/// ([`crate::teams::run_mode::is_team_session`]) rather than re-derived — it
/// already owns "which sessions are team runs" and covers both team task types.
#[must_use]
pub fn has_own_scheduler(key: &SessionId) -> bool {
    session_owner(key) != RecoveryKind::Chat
}

fn session_owner(key: &SessionId) -> RecoveryKind {
    if crate::teams::run_mode::is_team_session(key) {
        return RecoveryKind::Team;
    }
    match key {
        SessionId::Subagent { .. } => RecoveryKind::Child,
        SessionId::Ephemeral { ephemeral_id, .. }
            if ephemeral_id
                .starts_with(crate::agents::subagent_spawner::SUBAGENT_BG_CHILD_PREFIX) =>
        {
            RecoveryKind::Child
        }
        SessionId::Ephemeral { .. } => RecoveryKind::Unknown,
        SessionId::Task { task_type, .. }
            if task_type == CRON_TASK_TYPE || task_type == HEARTBEAT_TASK_TYPE =>
        {
            RecoveryKind::Wakeup
        }
        SessionId::Main { .. }
        | SessionId::DirectMessage { .. }
        | SessionId::Group { .. }
        | SessionId::Task { .. } => RecoveryKind::Chat,
    }
}

#[must_use]
pub(crate) fn unanswered_eligible(key: &SessionId) -> bool {
    session_owner(key) == RecoveryKind::Chat
}

/// What [`ResumeCoordinator::abandon`] is giving up on — the subject of the
/// sentence the user reads. The closer is the same `RunFinished { Abandoned }`
/// either way; the sentence is not, and a notice that says "an interrupted
/// run" about a session in which no run ever existed is the expensive kind
/// of wrong (criterion #17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Abandoned {
    /// A `RunStarted` with no finish: the run existed and was cut off.
    InterruptedRun,
    /// A seeded message no run ever picked up (§5.2): no run existed.
    UnansweredMessage,
}

impl Abandoned {
    /// The one-line sentence the user reads on BOTH faces — the in-band
    /// `SystemMessage` note and the origin-channel notice — derived once in
    /// [`ResumeCoordinator::abandon`].
    fn notice(self, reason: &str, locale: aleph_i18n::Locale) -> String {
        match self {
            Self::InterruptedRun => aleph_i18n::notifications::abandoned_run(locale, reason),
            Self::UnansweredMessage => aleph_i18n::notifications::abandoned_message(locale, reason),
        }
    }

    /// The note stored on a blocked goal.
    fn goal_note(self, reason: &str) -> String {
        match self {
            Self::InterruptedRun => format!(
                "Autonomous pursuit halted: its interrupted run was abandoned at daemon \
                 restart ({reason}). Re-set the goal to continue."
            ),
            Self::UnansweredMessage => format!(
                "Autonomous pursuit halted: the message that would have driven it was \
                 never picked up by a run and was abandoned at daemon restart ({reason}). \
                 Re-set the goal to continue."
            ),
        }
    }
}

/// A recovered run must bind the recorded pair, even when a successor exists.
pub(crate) fn snapshot_model(
    pinnable: Option<&std::collections::BTreeSet<String>>,
    env: &crate::session::events::RunEnvelopeSnapshot,
) -> Option<crate::gateway::model_override::ModelOverride> {
    use crate::providers::model_catalog::lifecycle::{lifecycle_for, ModelStatus};
    let provider = env.model_provider.as_deref()?.trim();
    let model = env.model.as_deref()?.trim();
    if provider.is_empty()
        || model.is_empty()
        || pinnable.is_some_and(|known| !known.contains(provider))
        || lifecycle_for(Some(provider), model).status == ModelStatus::Deprecated
    {
        return None;
    }
    Some(crate::gateway::model_override::ModelOverride::Qualified {
        provider: provider.to_owned(),
        model: model.to_owned(),
    })
}

#[derive(Debug, Default)]
pub(crate) struct ResumePlan {
    local_only: bool,
    handoff: Option<RunHandoff>,
    /// The project folder to resume in, `None` for the agent's own workspace.
    pub(crate) workspace: Option<std::path::PathBuf>,
    /// Unanswered seeds have no RunStarted evidence for the submission directory.
    workspace_proven: bool,
    /// The model pin to replay, after validation.
    pub(crate) model_override: Option<crate::gateway::model_override::ModelOverride>,
    /// Request metadata the resumed run carries: the three replayable knobs
    /// plus the tier CEILING (never the tier request rung — see
    /// [`crate::gateway::execution_engine::RESUME_TIER_CEILING_KEY`]), plus
    /// the two per-run facts (a plugin command's tool restriction, `/btw`
    /// stamp) under the keys their
    /// owning modules spell.
    pub(crate) knobs: HashMap<String, String>,
    /// What the model is told it lost, if anything.
    pub(crate) degrade: Option<crate::session::boundary_repair::DegradeNote>,
    /// Whether this resume gave something up (one or more sentences above).
    pub(crate) degraded: bool,
    /// Whether the crashed run's marker carried no envelope at all, so the
    /// resume follows today's session and global values.
    pub(crate) unsnapshotted: bool,
    /// Telecom provenance marker restore result. `None` when no RunStarted
    /// facts exist (writer-side failure); otherwise carries the restore
    /// decision from the marker.
    pub(crate) telecom_restore: Option<crate::gateway::telecom::persisted_marker::MarkerRestore>,
}

struct ResumeDispatch {
    request: RunRequest,
    agent: Arc<AgentInstance>,
    turn: Option<AdmittedTurn>,
}

impl ResumeDispatch {
    fn verify_seed(
        &self,
        events: &[SessionEventRecord],
        input_range: std::ops::RangeInclusive<EventSeq>,
    ) -> Result<(), ResumeRefusal> {
        let Some(turn) = self.turn.as_ref() else {
            return Ok(());
        };
        // A missing receipt is legacy only if the log has no persisted handoff seed.
        let verified = if turn.seed_turn_id.is_none() {
            turn.binding.revision == 0
                && !events.iter().any(|row| {
                    matches!(
                        &row.event,
                        SessionEvent::SeedProvenance {
                            handoff: Some(_),
                            ..
                        }
                    )
                })
        } else {
            live_boundary(turn, &self.request.run_id, events, events)
                .is_ok_and(|first| input_range.contains(&first))
        };
        if !verified {
            return Err(ResumeRefusal::AuthorityRefused(
                "The saved chat input is missing or does not match this run.".into(),
            ));
        }
        Ok(())
    }

    async fn replay_scope<F: std::future::Future>(&self, future: F) -> Option<F::Output> {
        let future = async {
            if self
                .request
                .metadata
                .contains_key(crate::projects::binding::WORKTREE_SESSION)
            {
                let root = self.request.workspace_path()?;
                crate::gateway::execution_engine::with_workspace_context(
                    &self.request,
                    root.to_owned(),
                    crate::gateway::busy_queue::workspace_evidence(&self.request)
                        .directory_binding(),
                    future,
                )
                .await
                .inspect_err(
                    |error| tracing::warn!(%error, "Refusing replay in a changed workspace"),
                )
                .ok()
            } else {
                Some(future.await)
            }
        };
        AdmittedTurn::scope(
            self.turn.clone(),
            self.request.run_id.clone(),
            crate::gateway::execution_engine::with_request_scope(&self.request, future),
        )
        .await
    }
}

#[derive(Clone, Copy)]
enum ReplayRunContext<'a> {
    Production {
        plan: &'a ResumePlan,
        verification: Decision,
    },
    #[cfg(test)]
    Fixture,
}

/// The per-run FACTS a `RunStarted` envelope freezes alongside the knobs —
/// the marker's own field names, spelled so the two facts cannot drift from
/// the metadata keys they are copied from and replayed to: the `/btw` stamp's
/// field IS the stamp's key (`btw::BTW_METADATA_KEY`), and the tool
/// restriction (a plugin command's `allowed-tools`; a skill's pre-grant is
/// per turn and never frozen) is named literally because its request-metadata
/// spelling belongs to
/// `slash_skill_scope` (`SLASH_SKILL_ALLOWED_TOOLS_KEY`) and is deliberately
/// not the marker's word.
///
/// Not knobs: no `custom` twin, no session / global rung, so `plan_resume`
/// below replays only recovery facts. `human_turn_id` belongs exclusively
/// to the original seed and must never be inherited by a resume.
/// That is why the array lives here rather than beside
/// [`crate::gateway::session_snapshot::RUN_ENVELOPE_KNOB_KEYS`]:
/// `session_snapshot.rs` is the knob decoder, and `btw` must never appear in
/// it in any spelling (`btw::guard_tests::btw_is_not_filed_with_the_five_session_knobs`
/// reads that file for the word). And not in `session::events` beside the
/// struct, so `session` keeps depending on nothing in `gateway`. The census
/// `session::events::tests::the_envelope_carries_exactly_the_published_knob_keys`
/// asserts the envelope's key set == KNOB ∪ FACT.
pub const RUN_ENVELOPE_FACT_KEYS: [&str; 7] = [
    "local_only",
    "handoff",
    "memory_partition",
    "allowed_tools",
    crate::gateway::btw::BTW_METADATA_KEY,
    "mode_route_reason",
    "human_turn_id",
];

/// Derive the plan above.
///
/// `dir_exists` is injected so the project-root arm is testable without
/// touching a filesystem; production passes `|p| p.is_dir()`.
///
/// Missing envelopes have no dispatchable model binding.
pub(crate) fn plan_resume(
    open_run: Option<&crate::session::reduction::RunStartFacts>,
    pinnable: Option<&std::collections::BTreeSet<String>>,
    dir_exists: &dyn Fn(&std::path::Path) -> bool,
) -> ResumePlan {
    use crate::gateway::execution_engine::RESUME_TIER_CEILING_KEY;

    let mut plan = ResumePlan::default();
    let Some(facts) = open_run else {
        plan.unsnapshotted = true;
        return plan;
    };
    // Telecom provenance belongs to the RunStarted facts, not to the optional
    // envelope. Initialize it before the legacy no-envelope return below so
    // admission can preserve the marker's fail-closed decision.
    plan.telecom_restore = Some(facts.telecom_provenance.restore());
    let mut sentences: Vec<String> = Vec::new();

    // Revisioned runs must reach admission with their original path, even if
    // it vanished. Only legacy runs may degrade to the agent workspace.
    let workspace_evidence = facts.workspace_evidence.clone().unwrap_or_else(|| {
        crate::session::events::WorkspaceEvidence::legacy(facts.project_root.as_deref())
    });
    plan.workspace_proven = facts.workspace_evidence.is_some() || facts.project_root.is_some();
    let binding = workspace_evidence.directory_binding();
    if let Some(binding) = &binding {
        plan.knobs.insert(
            crate::projects::DIRECTORY_KEY.into(),
            serde_json::to_string(binding).expect("workspace evidence contains UTF-8 paths"),
        );
    }
    if let Ok(Some(root)) = workspace_evidence.verified_path() {
        let path = std::path::PathBuf::from(root);
        if binding.is_some() || dir_exists(&path) {
            plan.workspace = Some(path);
        } else {
            sentences.push(format!(
                "This run was working in `{root}`; it resumes in this agent's default \
                 workspace because that folder no longer exists."
            ));
            plan.degraded = true;
        }
    }

    let Some(env) = facts.envelope.as_ref() else {
        plan.unsnapshotted = true;
        plan.degrade = degrade_note(sentences);
        return plan;
    };

    plan.local_only = env.local_only;
    plan.handoff = env.handoff.clone();
    for (key, value) in [
        (
            crate::config::types::policies::MODE_SESSION_KEY,
            env.session_mode.as_deref(),
        ),
        (
            crate::agents::thinking::THINK_LEVEL_SESSION_KEY,
            env.think_level.as_deref(),
        ),
        (
            crate::memory::session_memory_mode::MEMORY_MODE_SESSION_KEY,
            env.memory_mode.as_deref(),
        ),
        (RESUME_TIER_CEILING_KEY, env.exec_tier.as_deref()),
        ("mode_route_reason", env.mode_route_reason.as_deref()),
    ] {
        if let Some(v) = value.map(str::trim).filter(|v| !v.is_empty()) {
            plan.knobs.insert(key.to_string(), v.to_string());
            if key == crate::agents::thinking::THINK_LEVEL_SESSION_KEY {
                // RunEnvelopeSnapshot::from_knobs records a resolved ThinkLevel.
                plan.knobs.insert(
                    crate::agents::thinking::THINK_LEVEL_VERSION_KEY.into(),
                    "2".into(),
                );
            }
        }
    }

    // §6.3 per-run facts: snapshot rung only. Absent = "declared nothing" —
    // not a degrade, and never a session/global fallback.
    if let Some(tools) = env.allowed_tools.as_deref() {
        crate::gateway::execution_engine::slash_skill_scope::stamp_list(&mut plan.knobs, tools);
    }
    match env.btw.as_deref() {
        Some(stamp) if stamp == crate::gateway::btw::PROMOTE_STAMP => {
            // A promote is served before `admit_run` and is not a run, so a
            // marker carrying its sentinel is a writer-side oddity. Replaying
            // it would NOT reach the promote arm — that arm is gated on a
            // redirect from a MAIN key, and every stamped marker sits on the
            // side session the resume is addressed to — it would run a full
            // side-session turn under the read-only ceiling with `promote`
            // in its metadata: pointless, and not what the sentinel means.
            tracing::warn!(
                run_id = %facts.run_id,
                "resume: marker carries a promote stamp; a promote is not a run and is not replayed"
            );
        }
        Some(stamp) => {
            plan.knobs.insert(
                crate::gateway::btw::BTW_METADATA_KEY.to_string(),
                stamp.to_string(),
            );
        }
        None => {}
    }

    plan.model_override = snapshot_model(pinnable, env);

    plan.degrade = degrade_note(sentences);

    plan
}

// For an unanswered seed the anchor is the user row itself. For an interrupted
// run it is RunStarted, even if tools or synthetic messages have since landed.
pub(super) fn selection_refusal(
    events: &[SessionEventRecord],
    anchor: EventSeq,
) -> Option<ResumeRefusal> {
    events
        .iter()
        .rev()
        .skip_while(|row| row.seq > anchor)
        .take_while(|row| !matches!(row.event, SessionEvent::RunFinished { .. }))
        .find_map(|row| match &row.event {
            SessionEvent::UserMessage {
                content,
                synthetic: false,
                ..
            } => Some(content.blocks.iter().any(|block| {
                block.get("type").and_then(serde_json::Value::as_str)
                    == Some(crate::session::events::WORKSPACE_FEEDBACK_BLOCK)
            })),
            _ => None,
        })
        .unwrap_or(false)
        .then_some(ResumeRefusal::WorkspaceFeedbackRequiresResubmission)
}

fn unanswered_run(
    events: &[SessionEventRecord],
    user_seq: EventSeq,
) -> Option<crate::session::reduction::RunStartFacts> {
    let SessionEvent::SeedProvenance {
        execution: Some(execution),
        turn_id,
        loop_wakeup: None,
        local_only,
        handoff,
        telecom_provenance,
        source_run_id,
        ..
    } = crate::session::reduction::unanswered_seed_marker(events, user_seq)?
    else {
        return None;
    };
    if execution.run_id.trim().is_empty() || source_run_id.as_ref().is_some_and(|id| id != &execution.run_id)
        || handoff.as_ref().is_some_and(|proof| proof.input == HandoffInput::FastCommand)
        || !execution.envelope.valid_settings() || execution.envelope.local_only != *local_only
        || events.iter().filter(|row| row.seq < user_seq && matches!(&row.event, SessionEvent::SeedProvenance {turn_id:id,..} if id == turn_id)).count()!=1 {
        return None;
    }
    let mut env = execution.envelope.clone();
    env.handoff = handoff.clone();
    env.human_turn_id = Some(*turn_id);
    Some(crate::session::reduction::RunStartFacts {
        seq: user_seq,
        run_id: execution.run_id.clone(),
        project_root: None,
        workspace_evidence: Some(execution.workspace.clone()),
        envelope: Some(env),
        telecom_provenance: telecom_provenance.clone(),
    })
}

fn recovery_budget_available(request: &RunRequest) -> bool {
    crate::spend::recovery_allowed(&request.metadata, request.telecom_public.as_ref())
}

impl ResumePlan {
    fn budget_available(
        &self,
        row: Option<&crate::gateway::session_store::types::SessionMetadata>,
    ) -> bool {
        gate_provenance(self.telecom_restore.as_ref()).is_ok_and(|public| {
            crate::spend::recovery_allowed(&resume_metadata(None, row), public.as_ref())
        })
    }

    fn model_available(&self) -> bool {
        use crate::gateway::model_override::ModelOverride;
        use crate::providers::session_model_handle::{validate_persisted_model, SessionModelPref};
        match &self.model_override {
            Some(ModelOverride::Qualified { provider, model }) => {
                let pref = SessionModelPref {
                    provider: Some(provider.clone()),
                    model: model.clone(),
                };
                validate_persisted_model(&pref).is_ok_and(|resolved| resolved == pref)
            }
            _ => false,
        }
    }
}

/// One note out of however many sentences the plan collected.
fn degrade_note(sentences: Vec<String>) -> Option<crate::session::boundary_repair::DegradeNote> {
    (!sentences.is_empty())
        .then(|| crate::session::boundary_repair::DegradeNote::new(sentences.join(" ")))
}

/// The §8.2(b) sentence: a message the engine accepted (its task row was
/// written at `created_at_secs`) but never recorded, so the only honest
/// answer is to ask for it again. Quotes the head of the prompt so the user
/// can tell which message — by `char`, not byte, so a multibyte prompt cannot
/// split a code point (P7).
fn lost_input_notice(created_at_secs: i64, prompt: &str) -> String {
    let when = chrono::DateTime::from_timestamp(created_at_secs, 0)
        .map_or_else(|| created_at_secs.to_string(), |t| t.to_rfc3339());
    let head: String = prompt.chars().take(80).collect();
    aleph_i18n::notifications::lost_input(aleph_i18n::Locale::En, &head, &when)
}

/// The emitter a re-triggered run reports through.
///
/// Live frames go on the bus (`base`). The final reply additionally fans out
/// to the session's bound origin channel — the human who asked. Without that
/// the resumed run completed into a collect-and-drop emitter: the
/// crash-recovered answer existed only in the session log and the
/// Telegram/Slack user never heard back (R5). Mirrors `spawn_continuation_run`;
/// a Panel-only session (`gui:chat`, no origin route) has no channel to fan out
/// to and rides the bus alone. Best-effort: the boot scan may outrun a slow
/// channel connect — the fanout decorator warns-and-drops on send failure,
/// never fails the resumed run itself.
///
/// A resume that replays the `/btw` stamp (`is_side_question`) rides the bus
/// alone whatever the registry and route say — the same rule
/// `busy_queue/durable.rs` applies to a reinjected side question: a
/// re-delivered side answer must not land on the origin conversation unmarked
/// (`btw::format_side_answer`'s doc carries the census of fan-out sites).
///
/// `route` is a future, not a value, so the origin-route lookup is only paid
/// when it can matter: a stamped resume and a boot with no channel registry
/// (a Panel-only server) return before polling it.
///
/// A free function so the choice is testable with a registry and a route in
/// hand; `retrigger` is the only production caller.
async fn retrigger_emitter(
    base: Arc<dyn crate::gateway::event_emitter::EventEmitter + Send + Sync>,
    registry: Option<Arc<crate::gateway::channel_registry::ChannelRegistry>>,
    route: impl std::future::Future<Output = Option<(String, String)>>,
    is_side_question: bool,
) -> Arc<dyn crate::gateway::event_emitter::EventEmitter + Send + Sync> {
    if is_side_question {
        return base;
    }
    let Some(reg) = registry else {
        return base;
    };
    match route.await {
        Some((channel, conversation)) => Arc::new(
            crate::gateway::event_emitter::origin_fanout::OriginFanoutEmitter::new(
                base,
                reg,
                channel,
                conversation,
            )
            .with_derived_origin(),
        ),
        None => base,
    }
}

/// Build a resumed run's metadata: the resume marker, the original working
/// directory, and the session's owner/scope attribution.
///
/// The scope is the half that used to be missing. `run_loop::with_request_scope`
/// reads this map and nothing else, and `scope_from_metadata` is fail-closed —
/// so a resume that carries only `project_root` runs UNSCOPED, and
/// `session_write_id` falls through to the base partition, which
/// `partition_visible` rules org-tier and shares with everyone. A resumed room's
/// memory landed where every user could read it, silently.
///
/// `from_persisted` requires both columns present and coherent, so a legacy
/// (pre-P1) session stamps nothing and resumes exactly as it did before — the
/// same zero-change carve-out `goal_wait::rehydrate_owner_scope` and cron's
/// executor take, from the same durable columns.
/// The authority half (who, at what role, and whether at all) is decided
/// afterwards in [`ResumeCoordinator::retrigger`].
pub(crate) fn resume_metadata(
    workspace_override: Option<&std::path::Path>,
    session_meta: Option<&crate::gateway::session_store::types::SessionMetadata>,
) -> HashMap<String, String> {
    let mut metadata: HashMap<String, String> = HashMap::new();
    metadata.insert("resume".to_string(), "true".to_string());
    if let Some(p) = workspace_override {
        metadata.insert("project_root".to_string(), p.display().to_string());
    }
    if let Some(attr) = session_meta.and_then(|m| {
        crate::scope::ScopeAttribution::from_persisted(
            m.owner_user_id.as_deref(),
            m.scope_id.as_deref(),
        )
    }) {
        crate::scope::stamp_metadata(&mut metadata, &attr);
    }
    // The originating connection's role, same key and same source as
    // `handlers::agent::build_run_request`.
    //
    // `agent.resume` is member-open and KeyChecked, and `sessions.patch` lets a
    // member write `exec_tier` onto their OWN session — round 2 left that write
    // open precisely because the ceiling at resolution was supposed to bound
    // it. But the ceiling reads this key, and
    // `turn_context::role_is_operator(None)` is `true` ("absent role =
    // local/internal"), so a resumed run skipped both the clamp
    // (`ExecTier::most_restrictive(tier, global)`) and the operator-tool gate.
    // `stamp_origin_identity` below only reaches the writer of this key for
    // CHANNEL-origin sessions; a Panel session takes its early-return branch.
    //
    // Boot resume and the `/v1/admin` route have no caller scope, so this
    // writes nothing there — but that is no longer the whole answer:
    // `retrigger` then resolves the session owner's fire-time authority
    // (`scope::authority::resolve`), which stamps `caller_role = "member"`
    // over an absent role whenever that person is a member, and refuses the
    // resume outright for a deactivated or deleted one (round 11, N8).
    if let Some(role) = crate::gateway::caller_identity::current_caller_role() {
        metadata.insert("caller_role".to_string(), role);
    }
    metadata
}

const FAST_COMMAND_NOTICE: &str =
    "An interrupted fast command cannot be replayed. Check the result before retrying.";

// The six records emitted atomically by FastPathJournal::open bind the command to
// its tool call. A later input must never be covered by our RunFinished marker.
fn verified_fast_command(events: &[SessionEventRecord], index: usize) -> bool {
    use crate::session::events::TurnTrigger;
    let [.., turn, seed, user] = &events[..index] else {
        return false;
    };
    let [start, request, tracked, tail @ ..] = &events[index..] else {
        return false;
    };
    let SessionEvent::RunStarted {
        run_id,
        envelope: Some(env),
        telecom_provenance,
        ..
    } = &start.event
    else {
        return false;
    };
    let Some(proof) = env.handoff.as_ref() else {
        return false;
    };
    let Some(id) = proof.seed_turn_id else {
        return false;
    };
    let SessionEvent::ToolCallRequested {
        turn_id,
        call_id,
        identity: None,
        ..
    } = &request.event
    else {
        return false;
    };
    proof.input == HandoffInput::FastCommand
        && turn.seq.checked_add(5) == Some(tracked.seq)
        && !run_id.is_empty()
        && env.human_turn_id == Some(id)
        && matches!(&turn.event, SessionEvent::TurnStarted { turn_id, trigger: TurnTrigger::UserMessage, .. } if *turn_id == id)
        && matches!(&seed.event, SessionEvent::SeedProvenance {
            turn_id, handoff: Some(saved), source_run_id: Some(source), loop_wakeup: None,
            telecom_provenance: origin, ..
        } if *turn_id == id && saved == proof && source == run_id && origin == telecom_provenance)
        && matches!(&user.event, SessionEvent::UserMessage { turn_id, author_user_id, synthetic: false, .. }
            if *turn_id == id && author_user_id.as_ref().is_none_or(|owner| owner == &proof.owner_user_id))
        && *turn_id == id
        && !call_id.is_empty()
        && matches!(&tracked.event, SessionEvent::ToolExecutionTracked { key, parent: None, operation_owner_user_id: None, .. }
            if key.turn_id == id && key.call_id == *call_id)
        && !tail.iter().any(|row| {
            matches!(
                row.event,
                SessionEvent::SeedProvenance { .. }
                    | SessionEvent::UserMessage {
                        synthetic: false,
                        ..
                    }
            )
        })
}

// A durable switch request precedes the CAS. Its result can be missing after
// a crash. Only a subsequent RunStarted supplies a new execution workspace.
fn verify_workspace_history(
    events: &[SessionEventRecord],
    facts: &crate::session::reduction::RunStartFacts,
) -> Result<(), &'static str> {
    verify_directory_handoff(events, facts.seq)?;
    let evidence = facts.workspace_evidence.clone().unwrap_or_else(|| {
        crate::session::events::WorkspaceEvidence::legacy(facts.project_root.as_deref())
    });
    evidence.verified_path().map(|_| ())
}

fn verify_directory_handoff(
    events: &[SessionEventRecord],
    anchor: EventSeq,
) -> Result<(), &'static str> {
    if events.iter().rev().take_while(|r| r.seq > anchor).any(|r| {
        matches!(&r.event, SessionEvent::ToolCallRequested { name, input, .. }
            if name == "project_manage" && input.get("action").and_then(|v| v.as_str()) == Some("switch_directory"))
    }) {
        return Err("Directory switch interrupted. Verify the working directory with /cwd and submit the request again.");
    }
    Ok(())
}

fn require_workspace_proof(
    plan: &ResumePlan,
    row: Option<&crate::gateway::session_store::types::SessionMetadata>,
) -> Result<(), ResumeRefusal> {
    if !plan.workspace_proven
        && row
            .and_then(|row| row.identity_meta.as_ref())
            .is_some_and(|identity| identity.custom.contains_key(crate::projects::DIRECTORY_KEY))
    {
        return Err(ResumeRefusal::WorkspaceUnverified(
            "The submission directory was not recorded. Submit the message again.".into(),
        ));
    }
    Ok(())
}

/// Map a fire-time verdict onto a resume refusal. Pure, so the two refusal
/// arms are testable without a coordinator.
fn resume_authority(verdict: crate::gateway::fire_gate::FireVerdict) -> Result<(), ResumeRefusal> {
    match verdict {
        crate::gateway::fire_gate::FireVerdict::Proceed => Ok(()),
        crate::gateway::fire_gate::FireVerdict::Refused(r) => {
            Err(ResumeRefusal::AuthorityRefused(r))
        }
        crate::gateway::fire_gate::FireVerdict::Unknown(r) => {
            Err(ResumeRefusal::AuthorityUnknown(r))
        }
    }
}

/// The telecom-provenance gate, pure: map a restored marker onto either the
/// public context to re-stamp on the resumed `RunRequest` (`Some`), the
/// proof that the run was ordinary (`None`), or a fail-closed refusal.
///
/// Only an explicit `Ordinary` or `Public` marker may resume. A missing
/// restore (`None`: no `RunStarted` facts), a pre-marker `Legacy` record, and an `Unknown`/`Corrupt`
/// marker are all refused: absence is not proof of "ordinary". Refusal text
/// is generic on purpose (no region / binding / peer details).
///
/// Called as early as the marker is known (before authority preflight, the
/// attempt gate, boundary repair, the intent stamp and the retrigger) so a
/// refusal is side-effect free; `admit_resume` calls it again as defense in
/// depth.
fn gate_provenance(
    restore: Option<&crate::gateway::telecom::persisted_marker::MarkerRestore>,
) -> Result<Option<crate::gateway::telecom::public_context::TelecomPublicContext>, ResumeRefusal> {
    use crate::gateway::telecom::persisted_marker::MarkerRestore;
    match restore {
        None => Err(ResumeRefusal::TelecomProvenanceLegacy(
            "no run provenance marker: cannot prove the run was not telecom-originated".into(),
        )),
        Some(MarkerRestore::Ordinary) => Ok(None),
        Some(MarkerRestore::Public(ctx)) => Ok(Some(ctx.clone())),
        Some(MarkerRestore::LegacyUnproven) => Err(ResumeRefusal::TelecomProvenanceLegacy(
            "pre-marker record: cannot prove the run was not telecom-originated; \
             refusing to resume as ordinary until legacy records are drained"
                .into(),
        )),
        Some(MarkerRestore::Refuse(reason)) => {
            Err(ResumeRefusal::TelecomProvenanceUnreadable(reason.clone()))
        }
    }
}

/// The resumed run's `RunRequest`, built FROM `metadata` as the fire-time
/// grant for the session `row` admitted it (round 11, N8; ruling b):
/// `retrigger` executes exactly the request returned here, so the grant can
/// only land on what runs. `multi_user` is the room floor's mode
/// (`fire_gate::authorize_session_run`).
fn admit_resume<R>(
    resolve: R,
    multi_user: impl FnOnce() -> bool,
    row: Option<&crate::gateway::session_store::types::SessionMetadata>,
    mut metadata: HashMap<String, String>,
    session_id: &SessionId,
    workspace_override: Option<std::path::PathBuf>,
    model_override: Option<crate::gateway::model_override::ModelOverride>,
    plan: &ResumePlan,
) -> Result<RunRequest, ResumeRefusal>
where
    R: FnOnce(crate::scope::authority::FireSubject<'_>) -> crate::scope::authority::FireAuthority,
{
    // Provenance BEFORE authority: defense in depth behind the earlier
    // `gate_provenance` call in the boot/manual paths. A run whose origin
    // cannot be proven must never reach (or consume) a fire-time grant.
    let telecom_public = gate_provenance(plan.telecom_restore.as_ref())?;
    require_workspace_proof(plan, row)?;

    let mut granted = false;
    resume_authority(crate::gateway::fire_gate::authorize_session_run(
        |subject| {
            let authority = resolve(subject);
            granted = matches!(
                authority,
                crate::scope::authority::FireAuthority::Granted(_)
            );
            authority
        },
        multi_user,
        row,
        &mut metadata,
    ))?;
    crate::gateway::busy_queue::verify_directory_replay(
        &metadata,
        workspace_override.as_deref(),
        session_id,
        row,
        granted,
        crate::gateway::caller_identity::current_caller_is_loopback(),
    )
    .map_err(|reason| ResumeRefusal::WorkspaceUnverified(reason.into()))?;

    if plan.local_only {
        metadata.insert("local_only".into(), "true".into());
    }
    if model_override.is_some() {
        // Recheck the current catalog both at dispatch and at transport binding.
        metadata.insert(
            crate::gateway::model_override::USER_MODEL_OVERRIDE_METADATA.into(),
            "true".into(),
        );
    }
    Ok(RunRequest {
        run_id: uuid::Uuid::new_v4().to_string(),
        // Empty input — `FlowInput::Resume` ignores it; the session log
        // already holds the original UserMessage.
        input: String::new(),
        session_key: session_id.clone(),
        timeout_secs: None,
        metadata,
        attachments: Vec::new(),
        pending_media: Arc::new(tokio::sync::Mutex::new(Vec::new())),
        workspace_override: workspace_override
            .map(crate::sandbox::context::ExecWorkspace::Directory),
        max_iterations_override: None,
        model_override,
        telecom_public,
        telecom_authority: None,
    })
}

/// Resolve current authority before automatic limits. A hold preserves the
/// interrupted run, whereas a settled authority refusal closes it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum AttemptGate {
    /// Authority unknown: leave the candidate exactly as found — no stamp, no
    /// closer — and ask again next time.
    HoldUnspent(String),
    /// Authority refused: close the run once, with this reason, and spend no
    /// attempt.
    SettleRefused(String),
    Observe,
    Hold(HoldReason),
    /// Stamp this attempt ordinal, then retrigger.
    Stamp(u32),
}

/// See [`AttemptGate`]. Pure, so the order is testable without a
/// coordinator.
fn attempt_gate(
    authority: crate::gateway::fire_gate::FireVerdict,
    attempts: u32,
    config: &ResumeConfig,
    manual: bool,
    age_ms: i64,
) -> AttemptGate {
    use crate::gateway::fire_gate::FireVerdict;
    match authority {
        FireVerdict::Unknown(reason) => AttemptGate::HoldUnspent(reason),
        FireVerdict::Refused(reason) => AttemptGate::SettleRefused(reason),
        FireVerdict::Proceed => match automatic_stop(
            config,
            config.mode(RecoveryKind::Chat),
            manual,
            age_ms.max(0) as u64 / 1000,
            attempts,
        ) {
            Some(Decision::Hold(reason)) => AttemptGate::Hold(reason),
            Some(_) => AttemptGate::Observe,
            None => AttemptGate::Stamp(attempts.saturating_add(1)),
        },
    }
}

/// What the conversation reads when a resume is settled for a refused
/// authority: names nobody and discloses no account status. The notice goes
/// in-band and to the origin channel, and in a room both are read by every
/// participant — "`u-bob` was deactivated" is not theirs to learn (T09
/// re-review, N5). The operator's copy, with the person and the reason, is in
/// the report and the log.
const REFUSED_SETTLE_NOTICE: fn(aleph_i18n::Locale) -> String =
    aleph_i18n::notifications::resume_refused;

/// Record a refused-authority settle in `report` and return the sentence the
/// conversation may read.
///
/// The run is CLOSED (`RunFinished { Abandoned }`), so it counts under
/// `abandoned` — the `agent.resume` receipt then reads `abandoned`, not
/// `not_resumed`, whose own wording says "retry" (T09 re-review, N4). The
/// refusal entry keeps the full reason for the operator and says what the
/// user can do next: nothing is left to resume, the message has to be sent
/// again once the account may act.
pub(crate) fn record_refused_settle(
    session_id: &SessionId,
    reason: &str,
    report: &mut ResumeReport,
) -> String {
    report.abandoned += 1;
    report.refused.push((
        session_id.clone(),
        ResumeRefusal::AuthorityRefused(format!(
            "{reason}. The run was closed, not left pending: once the account is \
             reactivated, send the message again."
        )),
    ));
    REFUSED_SETTLE_NOTICE(aleph_i18n::Locale::En)
}

/// When this candidate was last *alive*, in recording time.
///
/// Measured from the last thing that happened inside the run, not from the
/// marker that opened it. A long-running agent whose `RunStarted` is three days
/// old and whose last tool call landed a minute before the crash is the exact
/// candidate resume exists for; on the marker alone it was abandoned as "too
/// old", while a run that opened seconds before a crash and did nothing was
/// resumed. Whole classes of long agent runs were unresumable and the counter
/// said `abandoned`, which reads like a decision rather than a mismeasurement.
///
/// The marker still participates (`max`): a run that opened and recorded
/// nothing has no in-scope activity at all, and the marker's own recording time
/// is then the newest fact the log has about it. Pure, and separate from
/// [`ResumeCoordinator::handle_interrupted`], so the rule is falsifiable
/// without a coordinator, a store and an execution adapter.
///
/// `run_started` is the record that OPENED the run (`reduction.run_anchor`'s),
/// never "the last marker": since §5.1 the last marker is usually the newest
/// `ResumeAttempted`, and a coordinator's intent stamp is not the run being
/// alive — measured from it, `max_age_secs` would count from the last attempt
/// instead of the interruption. `progress.last_activity_at` excludes the stamp
/// for the same reason.
fn last_alive_at(
    reduction: &crate::session::reduction::RunReduction,
    run_started: &SessionEventRecord,
) -> crate::session::events::Timestamp {
    match reduction.progress.last_activity_at {
        Some(activity) => activity.max(run_started.created_at_ms),
        None => run_started.created_at_ms,
    }
}

/// Boot-scan coordinator. Constructed at boot with the durable event store,
/// the config, and the re-trigger collaborators (execution adapter + agent
/// registry). Mirrors the cron / heartbeat system-initiated-run precedent.
pub struct ResumeCoordinator {
    event_store: Arc<dyn SessionEventStore>,
    config: ResumeConfig,
    execution_adapter: Arc<dyn ExecutionAdapter>,
    agent_registry: Arc<AgentRegistry>,
    /// Source of the resumed session's persisted owner/scope. See
    /// [`ResumeCoordinator::retrigger`] for why a resume that carries the
    /// workspace but not the scope writes the room's memory to the org
    /// partition.
    session_store: Arc<dyn crate::gateway::session_store::SessionStore>,
    /// Where a resumed run's live frames go. Required — a bus is one
    /// `GatewayEventBus::new()` away even in tests, so there is no `Option`
    /// escape hatch that could re-introduce the collect-and-drop shape.
    ///
    /// Without it a recovered run is *visibly running and provably
    /// unstoppable*: `SessionRunRegistry::try_claim` broadcasts
    /// `RunningSetChanged` unconditionally so the sidebar lights up, while the
    /// `run_id` minted below never reaches a client — and that run_id is the
    /// only key `chat.abort` and `agent.cancel` accept. See
    /// [`ResumeCoordinator::retrigger`].
    event_bus: Arc<crate::gateway::event_bus::GatewayEventBus>,
    /// Bounds resumes in flight: `[resume] max_concurrent` permits, shared by
    /// the boot scan's fan-out ([`launch_resume`](Self::launch_resume)) and
    /// on-demand resumes ([`resume_session`](Self::resume_session)).
    ///
    /// One permit spans a candidate's whole resume — boundary repair AND
    /// re-trigger — and is taken by those two entry points only. `retrigger`
    /// takes none of its own: nested inside a held permit, a second acquire
    /// deadlocks as soon as `max_concurrent` candidates each hold a permit
    /// and wait for a second one (three candidates under a cap of 2 is
    /// enough; a cap of 1 is only the smallest case).
    semaphore: Arc<Semaphore>,
    /// Session keys with a resume in flight, so one session is never resumed
    /// twice at once. See [`ResumeReport::busy`] for what the second winner
    /// would corrupt.
    ///
    /// A `std::sync::Mutex` around a `HashSet`, never held across an `.await` —
    /// the claim and the release are each a single lock/insert/drop, and the
    /// slot itself is an RAII guard so an early return or a panic mid-resume
    /// cannot leave a session permanently unresumable.
    in_flight: std::sync::Mutex<std::collections::HashSet<String>>,
    /// The `agent_tasks` table, for the §8.2(b) pass: a Main-lane row the
    /// engine wrote before it seeded the session is the only trace of a
    /// message that died between the two writes. `None` on a deployment
    /// without the resilience database — then no such row exists to
    /// adjudicate, and the pass is a no-op for the honest reason.
    state_database: Option<Arc<crate::resilience::StateDatabase>>,
    /// Bridge-side preparer that turns a dangling call into a single-use
    /// replay permit (§S3). `None` until the bin crate wires one in (§S4);
    /// the replay-dangling pass is then inert and the VerifyOnly boundary
    /// repair answers every dangling call. Optional so the in-crate
    /// coordinator stays constructible without the bridge layer.
    replay_preparer: Option<Arc<dyn ReplayPreparer>>,
}

/// RAII claim on one session's resume slot.
struct ResumeSlot<'a> {
    owner: &'a std::sync::Mutex<std::collections::HashSet<String>>,
    key: String,
}

impl Drop for ResumeSlot<'_> {
    fn drop(&mut self) {
        // Poison-safe (P7): recover the guard rather than leak the slot — a
        // panicked resume must not make the session unresumable forever.
        self.owner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

impl ResumeCoordinator {
    /// Construct a coordinator.
    pub fn new(
        event_store: Arc<dyn SessionEventStore>,
        config: ResumeConfig,
        execution_adapter: Arc<dyn ExecutionAdapter>,
        agent_registry: Arc<AgentRegistry>,
        session_store: Arc<dyn crate::gateway::session_store::SessionStore>,
        event_bus: Arc<crate::gateway::event_bus::GatewayEventBus>,
    ) -> Self {
        let permits = config.max_concurrent.max(1);
        Self {
            event_store,
            config,
            execution_adapter,
            agent_registry,
            session_store,
            event_bus,
            semaphore: Arc::new(Semaphore::new(permits)),
            in_flight: std::sync::Mutex::new(std::collections::HashSet::new()),
            state_database: None,
            replay_preparer: None,
        }
    }

    /// Hand the coordinator the `agent_tasks` table so the boot scan can
    /// adjudicate the rows whose seed never reached the log (§8.2(b)).
    #[must_use]
    pub fn with_state_database(mut self, db: Arc<crate::resilience::StateDatabase>) -> Self {
        self.state_database = Some(db);
        self
    }

    /// Share boot and manual recovery capacity with native dispatchers.
    #[must_use]
    pub fn with_task_scheduler(
        mut self,
        scheduler: &crate::tasks::coordination::scheduler::TaskScheduler,
    ) -> Self {
        self.semaphore = scheduler.recovery_slots.clone();
        self
    }

    /// Hand the coordinator the bridge-side replay preparer (§S3). Without
    /// this the replay-dangling pass is inert and every dangling call falls
    /// through to the VerifyOnly boundary repair.
    #[must_use]
    pub fn with_replay_preparer(mut self, preparer: Arc<dyn ReplayPreparer>) -> Self {
        self.replay_preparer = Some(preparer);
        self
    }

    /// Take this session's resume slot, or `None` if a resume is already in
    /// flight for it.
    /// Does the engine have a turn in flight on this session right now?
    ///
    /// The authoritative in-memory admission gate, asked of the adapter rather
    /// than re-derived: [`ExecutionAdapter::running_sessions`] is the same set
    /// `gateway.metrics.run_concurrency` publishes and the same one the queue
    /// admits against. An adapter with no run registry answers with an empty
    /// set, which is honest for it (a `SimpleExecutionEngine` runs nothing
    /// concurrently) and is why this is not a fail-closed predicate the way
    /// `marker_balance::retire_from_and_close_run`'s is: that one closes the
    /// marker of a run the *user* just cut, this one only ever declines to
    /// touch a log.
    fn is_running(&self, session_id: &SessionId) -> bool {
        let key = session_id.to_key_string();
        self.execution_adapter.running_sessions().contains(&key)
    }

    /// Leave a session alone, counted as `busy`, while the engine has a turn
    /// in flight on it. Returns `true` when the caller must stop.
    ///
    /// The one gate every arm that appends to a candidate's log asks before
    /// its first append: the delegated hand-back, the interrupted repair and
    /// the unanswered stamp. The scan runs while the gateway is already
    /// accepting requests, so a candidate that reduced as open or unanswered
    /// when its markers were loaded may have a live run by the time its turn
    /// comes. That run's own records are then what the arm reads, and every
    /// append it makes — a `ToolError` for an in-flight call, a closer, a
    /// stamp, a duplicate retrigger — lands in the middle of it.
    ///
    /// Check-then-act: a run admitted between this read and the arm's first
    /// append still races it. Closing that window needs the coordinator to
    /// hold the engine's claim on the session for the repair's span, which it
    /// does not have (FOLLOW-UP F28 / F30).
    fn defer_if_running(&self, session_id: &SessionId, report: &mut ResumeReport) -> bool {
        if !self.is_running(session_id) {
            return false;
        }
        tracing::info!(
            session = ?session_id,
            "resume: the engine is running this session right now; leaving the log alone"
        );
        report.busy += 1;
        true
    }

    fn try_claim_resume(&self, session_id: &SessionId) -> Option<ResumeSlot<'_>> {
        let key = session_id.to_key_string();
        let inserted = self
            .in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone());
        inserted.then(|| ResumeSlot {
            owner: &self.in_flight,
            key,
        })
    }

    /// Start the boot scan: classify every candidate and act on it in its own
    /// task, `[resume] max_concurrent` at a time, without waiting for any of
    /// them. The caller reads [`ResumeLaunch::pending`] to hold back queued
    /// input for the sessions the scan will visit, then
    /// [`ResumeLaunch::settle`]s for the report — or calls
    /// [`resume_interrupted_runs`](Self::resume_interrupted_runs) for both at
    /// once.
    ///
    /// Fanned out because one slow candidate (a resumed run's `execute` is the
    /// whole run) used to hold every later candidate behind it. Each task
    /// holds one permit across its candidate's repair AND re-trigger, so the
    /// cap bounds runs in flight, not just dispatches.
    ///
    /// Best-effort: any failure is logged and skipped; never panics, never
    /// blocks boot. When `config.enabled` is false the scan itself is
    /// skipped — no candidate is visited, `walked` stays false — but the
    /// launch is still returned, because [`ResumeLaunch::settle`] has one
    /// job that flag does not govern: a message lost before it was recorded
    /// (§8.2(b)) is not a run to resume, so boot settles a disabled launch
    /// too.
    pub async fn launch_resume(self: &Arc<Self>) -> ResumeLaunch {
        let mut launch = ResumeLaunch {
            pending: std::collections::HashSet::new(),
            walked: false,
            tasks: tokio::task::JoinSet::new(),
            sessions: HashMap::new(),
            me: Arc::clone(self),
            report: ResumeReport::default(),
        };

        if !self.config.enabled {
            tracing::debug!("resume disabled ([resume] enabled = false); skipping scan");
            return launch;
        }

        let marker_groups = match self.event_store.load_run_markers().await {
            Ok(g) => g,
            Err(e) => {
                tracing::warn!(error = %e, "resume scan failed; skipping resume");
                return launch;
            }
        };
        launch.walked = true;

        // `pending` is deliberately OVER-inclusive: every session the scan will
        // VISIT (not only the ones a marker-only slice already calls
        // Interrupted). An `Unanswered` verdict is invisible to a marker slice
        // (the task reads it from a bounded tail), so a narrower set would
        // release a survivor into a session the scan is about to act on.
        let mut seen: std::collections::HashSet<SessionId> = std::collections::HashSet::new();
        let group_count = marker_groups.len();
        for (ordinal, (session_id, slice)) in marker_groups.into_iter().enumerate() {
            seen.insert(session_id.clone());
            if !has_own_scheduler(&session_id) {
                launch.pending.insert(session_id.to_key_string());
            }
            let me = Arc::clone(self);
            let semaphore = Arc::clone(&self.semaphore);
            let named = session_id.clone();
            let task = launch.spawn_candidate(async move {
                let mut part = ResumeReport::default();
                match semaphore.acquire_owned().await {
                    Ok(_permit) => {
                        me.resume_from_markers(&session_id, &slice, false, &mut part)
                            .await;
                    }
                    Err(e) => part.refused.push((
                        session_id,
                        ResumeRefusal::RetriggerFailed(format!("resume semaphore closed: {e}")),
                    )),
                }
                (ordinal, part)
            });
            launch.sessions.insert(task.id(), named);
        }

        // §5.2: a session that crashed between its seed and its first
        // `RunStarted` has NO marker, so the tasks above never visit it. The
        // activity window (the same one `ProjectionReconciler::candidates`
        // walks) is where such a session shows up: `execute()` stamps the row's
        // `last_active_at` before seeding. Sessions the marker scan already
        // visited are skipped — their Clean arm asks this question itself —
        // and so are sessions the Unanswered arm may never retrigger, so
        // `pending` does not hold their queued input for nothing.
        //
        // Round UP so a sub-minute horizon still admits something: the filter
        // is minute-granular and `0` would mean "nothing is recent".
        let active_minutes =
            u32::try_from(self.config.max_age_secs.div_ceil(60).max(1)).unwrap_or(u32::MAX);
        match self
            .session_store
            .list_sessions(crate::gateway::session_store::types::SessionFilter {
                active_minutes: Some(active_minutes),
                ..Default::default()
            })
            .await
        {
            Ok(rows) => {
                for (offset, meta) in rows.into_iter().enumerate() {
                    let Some(id) = SessionId::from_key_string(&meta.key) else {
                        // A stored key this process cannot parse is a session
                        // nothing can be asked of — say so rather than dropping
                        // it in silence (the reconciler twin does the same).
                        // Not a report counter: every counter on this report
                        // reaches the wire, and this row has no session to
                        // name there.
                        tracing::warn!(
                            key = %meta.key,
                            "resume: unparseable session key in the activity window; not scanned for an unanswered message"
                        );
                        continue;
                    };
                    if seen.contains(&id) || !unanswered_eligible(&id) {
                        continue;
                    }
                    launch.pending.insert(id.to_key_string());
                    let me = Arc::clone(self);
                    let semaphore = Arc::clone(&self.semaphore);
                    // After every marker group, so the settled report lists
                    // marker candidates first and window candidates after.
                    let ordinal = group_count + offset;
                    let named = id.clone();
                    let task = launch.spawn_candidate(async move {
                        let mut part = ResumeReport::default();
                        match semaphore.acquire_owned().await {
                            Ok(_permit) => {
                                let Some(_slot) = me.try_claim_resume(&id) else {
                                    part.busy += 1;
                                    return (ordinal, part);
                                };
                                if me.check_unanswered(&id, &[], false, &mut part).await {
                                    part.scanned += 1;
                                }
                            }
                            Err(e) => part.refused.push((
                                id,
                                ResumeRefusal::RetriggerFailed(format!(
                                    "resume semaphore closed: {e}"
                                )),
                            )),
                        }
                        (ordinal, part)
                    });
                    launch.sessions.insert(task.id(), named);
                }
            }
            Err(e) => tracing::warn!(
                error = %e,
                "resume: activity-window listing failed; marker-less unanswered sessions not scanned"
            ),
        }

        launch
    }

    /// Scan for interrupted runs and re-trigger each, waiting for all of them:
    /// [`launch_resume`](Self::launch_resume) + [`ResumeLaunch::settle`].
    pub async fn resume_interrupted_runs(self: &Arc<Self>) -> ResumeReport {
        self.launch_resume().await.settle().await
    }

    /// Hand a session back to the scheduler that owns it: answer the calls its
    /// crash left dangling, then close the run marker so the scan does not
    /// re-classify it as interrupted on every later boot.
    ///
    /// Still none of [`Self::abandon`]'s other three steps: this is not an
    /// abandonment. The owning scheduler decides whether the *work* is redone,
    /// so blocking the session's goal or telling the user "could not be
    /// resumed" would both be false — the goal block in particular would be a
    /// wrong permanent verdict on a unit that is about to recover normally.
    ///
    /// But the crash boundary is not the scheduler's decision, it is a fact
    /// about the log, and leaving it unrepaired meant this arm produced a
    /// session whose next run replays a `tool_use` with no `tool_result` — the
    /// exact silent drop [`crate::session::boundary_repair`] exists for. The
    /// team dispatcher repairs its own member sessions in `reclaim_orphaned`;
    /// cron and heartbeat have no such pass, so this arm is their only repair.
    ///
    /// Returns whether anything was written, so the caller can tell "handed
    /// back" from "could not read its log".
    async fn hand_back_to_scheduler(
        &self,
        session_id: &SessionId,
    ) -> Result<(), crate::session::SessionError> {
        let report = crate::session::boundary_repair::repair_and_close_abandoned(
            self.event_store.as_ref(),
            session_id,
        )
        .await?;
        if report.deferred > 0 {
            return Err(SessionError::ReplayInProgress);
        }
        tracing::info!(
            session = ?session_id,
            repaired = report.appended,
            closed = ?report.closed_run_id,
            "resume: crash boundary repaired and marker closed for the owning scheduler"
        );
        Ok(())
    }

    /// Classify one session's run markers and act on the verdict.
    ///
    /// Explicit continuation bypasses automatic limits only. Both paths share
    /// authorization, model validation, boundary repair and linked attempts.
    async fn resume_from_markers(
        &self,
        session_id: &SessionId,
        slice: &MarkerSlice,
        manual: bool,
        report: &mut ResumeReport,
    ) {
        // Claimed before anything reads the log. `repair_boundary` is a
        // read-then-append: two concurrent resumes of one session both compute
        // the same repair set and both append it, leaving one `call_id` with
        // two `ToolError`s. `harness::agent::prompt` downgrades the second one
        // to a plain user note rather than sending an invalid pair, so the cost
        // is duplicated prose the model must reconcile, not an API rejection.
        // The boot scan fans out but claims one slot per session, so two of
        // its candidates never collide; `busy` still counts an on-demand
        // resume racing the scan, which is spawned while the gateway is
        // already accepting requests.
        let Some(_slot) = self.try_claim_resume(session_id) else {
            tracing::info!(
                session = ?session_id,
                "resume: already in flight for this session; leaving it alone"
            );
            report.busy += 1;
            return;
        };
        report.scanned += 1;
        // The slice before the markers: one the store could not decode is
        // refused here, under its own kind, BEFORE any arm reads it as a
        // list. `Err` is "I do not know what this session holds" — never
        // "it holds no markers" (criterion #8).
        let markers = match slice {
            Ok(markers) => markers,
            Err(undecodable) => {
                self.refuse_log(session_id, LogContradiction::from(undecodable), report);
                return;
            }
        };
        match reduce_disposition(markers) {
            // No run is open. The markers cannot say whether the LAST user
            // message was ever answered — that lives in the message tail
            // (§5.2) — so `Clean` is only half the verdict here, and the
            // other half is asked before the session is filed as skipped.
            //
            // `Unanswered` is unreachable from a marker-only slice (the
            // list face's honest ceiling). It shares the arm rather than
            // being filed under `skipped`: if a caller ever hands a wider
            // slice, the answer is re-derived from the tail read and acted
            // on, so the word cannot be wrong in the confident direction.
            Ok(RunDisposition::Clean | RunDisposition::Unanswered { .. }) => {
                if !self
                    .check_unanswered(session_id, markers, manual, report)
                    .await
                {
                    report.skipped += 1;
                }
            }
            // Not ours to resume: the team dispatcher / cron / heartbeat
            // each recover their own interrupted work, and a second driver
            // on top of that is a duplicate run, not a safety net. Close
            // the dangling marker so the next boot does not re-decide this.
            // Child transcripts belong to the native dispatcher. Closing them here
            // destroys the very evidence it needs to reconcile its receipt.
            Ok(RunDisposition::Interrupted { .. })
                if session_owner(session_id) == RecoveryKind::Child =>
            {
                report.delegated += 1;
            }
            Ok(RunDisposition::Interrupted { .. })
                if session_owner(session_id) == RecoveryKind::Unknown =>
            {
                report.skipped += 1;
            }
            Ok(RunDisposition::Interrupted { .. }) if has_own_scheduler(session_id) => {
                // Handing recovery back does not mean handing the log back:
                // the marker close and the boundary repair are facts about
                // this session that only a reader of its log can write. But
                // both are appends, so they may only happen while nobody else
                // is writing — a session the engine is running RIGHT NOW is
                // mid-turn, and a `RunFinished` appended into the middle of a
                // live run is the `FinishWithoutStart` this round exists to
                // stop producing.
                if self.defer_if_running(session_id, report) {
                    return;
                }
                tracing::info!(
                    session = ?session_id,
                    "resume: session has its own scheduler; handing recovery back to it"
                );
                if let Err(e) = self.hand_back_to_scheduler(session_id).await {
                    // Not `delegated`: nothing was handed back. A refusal here
                    // reads as "I could not repair this log", which is exactly
                    // what the `refused` bucket says and exactly what a
                    // `delegated` counter would hide.
                    tracing::warn!(
                        session = ?session_id,
                        error = %e,
                        "resume: delegated hand-back failed; leaving the marker open"
                    );
                    report.refused.push((
                        session_id.clone(),
                        ResumeRefusal::BoundaryRepairFailed(e.to_string()),
                    ));
                    return;
                }
                report.delegated += 1;
            }
            Ok(RunDisposition::Interrupted { .. }) => {
                self.handle_interrupted(session_id, manual, None, report)
                    .await;
            }
            Err(c) => self.refuse_log(session_id, c, report),
        }
    }

    /// File a session under `refused` for a log the reducer (or the store's
    /// decoder) would not read.
    ///
    /// A refused log is "I do not know", not "clean": it is deliberately NOT
    /// counted as `skipped` (which `status_of` renders `already_finished`).
    /// It goes in the `refused` bucket, which `status_of` reads BEFORE every
    /// counter that could be mistaken for a verdict.
    fn refuse_log(
        &self,
        session_id: &SessionId,
        contradiction: LogContradiction,
        report: &mut ResumeReport,
    ) {
        tracing::warn!(
            session = ?session_id,
            kind = contradiction.tag(),
            contradiction = %contradiction,
            "resume: session log refused; not resuming"
        );
        report.refused.push((
            session_id.clone(),
            ResumeRefusal::LogInconsistent(contradiction),
        ));
    }

    /// Resume one session on demand.
    ///
    /// Boot is not the only moment a run can be found interrupted — the boot
    /// scan runs once, so a session that was interrupted while the daemon kept
    /// running, or one whose resume was skipped because a transient error ate
    /// its candidate, had no second chance and no way to ask for one. This is
    /// that way: `agent.resume` on the gateway and `aleph-server resume` on the
    /// CLI both land here.
    ///
    /// Deliberately does **not** consult `config.enabled`. That switch governs
    /// the *automatic* scan — whether the daemon resumes things nobody asked it
    /// to. An operator naming a session has already made the decision the switch
    /// exists to defer, and silently ignoring an explicit request is the kind of
    /// no-op that reads as a broken feature.
    ///
    /// Manual requests share the boot boundary checks and permit pool,
    /// bypassing only automatic age, mode and attempt limits.
    ///
    /// Reads the same cross-session marker query boot uses and picks this
    /// session out of it, rather than adding a narrower query. On-demand resume
    /// is an operator action measured in ones per hour, and one query with one
    /// grouping rule cannot drift from itself.
    ///
    /// A session with no run markers at all is still asked the §5.2 question
    /// — did its last user message go unanswered? — under a claimed slot.
    /// When the answer is no, the zero report (`scanned == 0`) is what the
    /// caller renders as "nothing to resume" — not an error, because "this
    /// session never ran anything" is a legitimate answer to the question.
    pub async fn resume_session(
        &self,
        session_id: &SessionId,
    ) -> Result<ResumeReport, crate::session::service::SessionError> {
        let mut report = ResumeReport::default();
        let groups = self.event_store.load_run_markers().await?;
        // The same `max_concurrent` permit the boot scan's tasks hold, taken
        // here for the same span: repair + re-trigger, on either arm below.
        // `retrigger` takes none of its own (see `semaphore`).
        let _permit = self
            .semaphore
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| SessionError::Other(format!("resume semaphore closed: {e}")))?;
        let Some((_, slice)) = groups.into_iter().find(|(sid, _)| sid == session_id) else {
            let Some(_slot) = self.try_claim_resume(session_id) else {
                report.busy += 1;
                return Ok(report);
            };
            if self
                .check_unanswered(session_id, &[], true, &mut report)
                .await
            {
                report.scanned += 1;
            }
            return Ok(report);
        };
        self.resume_from_markers(session_id, &slice, true, &mut report)
            .await;
        tracing::info!(
            session = ?session_id,
            resumed = report.resumed,
            abandoned = report.abandoned,
            skipped = report.skipped,
            "on-demand resume complete"
        );
        Ok(report)
    }

    /// One reduction supplies the authority and automatic checks, the model
    /// binding, the crash-boundary repair and the linked attempt stamp.
    ///
    /// The repair used to re-read and re-reduce the log itself, so "what state
    /// is this candidate in" was answered twice per candidate, at two moments,
    /// with an append in between. Two derivations of one fact is the shape
    /// this round exists to remove.
    ///
    /// Read the current attempt count under the same cut as the run facts.
    async fn handle_interrupted(
        &self,
        session_id: &SessionId,
        manual: bool,
        expected: Option<crate::session::replay::RecoveryCut>,
        report: &mut ResumeReport,
    ) {
        if self.defer_if_running(session_id, report) {
            return;
        }
        let events = match self.event_store.load_recovery_events(session_id).await {
            Ok(events) => events,
            // A row this build cannot decode is the log refusing to be read,
            // under the same kind the marker scan names — not a failed repair,
            // which is what the arm below says.
            Err(SessionError::UndecodableRecord(u)) => {
                self.refuse_log(session_id, LogContradiction::from(&u), report);
                return;
            }
            Err(e) => {
                tracing::warn!(
                    session = ?session_id,
                    error = %e,
                    "resume: candidate log unreadable; skipping candidate"
                );
                report.refused.push((
                    session_id.clone(),
                    ResumeRefusal::BoundaryRepairFailed(e.to_string()),
                ));
                return;
            }
        };
        if expected.is_some() && events.cut != expected {
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::Policy(HoldReason::Incomplete),
            ));
            return;
        }
        let reduction = match reduce_recovery_run(&events) {
            Ok(reduction) => reduction,
            Err(c) => {
                self.refuse_log(session_id, c, report);
                return;
            }
        };
        if events.history_gap {
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::Policy(HoldReason::Incomplete),
            ));
            return;
        }
        report.contradictions += reduction.contradictions.len();
        // Another resume may have spent an attempt or closed the run while we waited.
        let attempts = match reduction.disposition {
            RunDisposition::Interrupted { attempts } => attempts,
            RunDisposition::Unanswered { user_seq, attempts } => {
                if unanswered_eligible(session_id) {
                    self.handle_unanswered(
                        session_id,
                        user_seq,
                        &events.events,
                        attempts,
                        manual,
                        report,
                    )
                    .await;
                }
                return;
            }
            RunDisposition::Clean => {
                report.skipped += 1;
                return;
            }
        };

        // The run being resumed: the last `RunStarted`, read off the SAME
        // reduction everything below reads — not "the last marker", which
        // since §5.1 is usually the newest `ResumeAttempted` stamp. Its record
        // dates the run (`last_alive_at`) and its seq is the stamp's target.
        // The disposition guarantees a `RunStarted` after the last finish, so
        // this cannot miss; if the two reads of the log ever disagree, refuse
        // rather than resume a run whose anchor nobody can name.
        let Some((opening, run_started)) = reduction.run_anchor.and_then(|seq| {
            events
                .events
                .iter()
                .enumerate()
                .find(|(_, row)| row.seq == seq)
        }) else {
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::IntentStampFailed("interrupted run has no RunStarted anchor".into()),
            ));
            return;
        };

        if let Some(refusal) = selection_refusal(&events.events, run_started.seq) {
            report.refused.push((session_id.clone(), refusal));
            return;
        }
        let plan = plan_resume(
            reduction.open_run.as_ref(),
            crate::providers::session_model_handle::pinnable_providers().as_ref(),
            &|p| p.is_dir(),
        );

        // Either receipt identifies the command. Closing it requires both, even
        // before the ordinary workspace and age gates can abandon a run.
        let command_seed = matches!(&events.events[..opening], [.., seed, _] if matches!(
            &seed.event, SessionEvent::SeedProvenance { handoff: Some(proof), .. }
                if proof.input == HandoffInput::FastCommand
        ));
        if command_seed
            || plan
                .handoff
                .as_ref()
                .is_some_and(|proof| proof.input == HandoffInput::FastCommand)
        {
            if !verified_fast_command(&events.events, opening)
                || !reduction.contradictions.is_empty()
                || reduction
                    .dangling
                    .iter()
                    .any(|call| call.seq != run_started.seq.saturating_add(1))
            {
                report.refused.push((
                    session_id.clone(),
                    ResumeRefusal::AuthorityRefused(
                        "Cannot verify the interrupted fast command and its pending input.".into(),
                    ),
                ));
                return;
            }
            let head = events.events.last().map_or(run_started.seq, |row| row.seq);
            if let Err(refusal) = self
                .close_fast_command(session_id, &plan, &reduction, head)
                .await
            {
                report.refused.push((session_id.clone(), refusal));
                return;
            }
            report.abandoned += 1;
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::AuthorityRefused(FAST_COMMAND_NOTICE.into()),
            ));
            return;
        }

        if let SessionEvent::RunStarted { run_id, .. } = &run_started.event {
            let session_key = session_id.to_key_string();
            let owned_by_wakeup = events
                .events
                .iter()
                .take_while(|record| record.seq < run_started.seq)
                .any(|record| {
                    matches!(&record.event, SessionEvent::SeedProvenance {
                    loop_wakeup: Some(origin), ..
                } if origin.run_id == *run_id && origin.key.session_id == session_key)
                });
            if owned_by_wakeup {
                match self.hand_back_to_scheduler(session_id).await {
                    Ok(()) => report.delegated += 1,
                    Err(error) => report.refused.push((
                        session_id.clone(),
                        ResumeRefusal::BoundaryRepairFailed(error.to_string()),
                    )),
                }
                return;
            }
        }

        // Leave an anomalous log untouched: its timeline cannot be verified.
        if reduction
            .contradictions
            .iter()
            .any(|c| matches!(c, LogContradiction::ClockAnomaly { .. }))
        {
            tracing::warn!(
                session = ?session_id,
                "resume: candidate log has a clock anomaly; its age is unknown, leaving it alone"
            );
            report.skipped_unknown_age += 1;
            return;
        }

        if let Err(refusal) = gate_provenance(plan.telecom_restore.as_ref()) {
            tracing::warn!(
                session = ?session_id,
                reason = refusal.reason(),
                "resume: telecom provenance not provable; leaving the candidate untouched"
            );
            report.refused.push((session_id.clone(), refusal));
            return;
        }

        // Require the exact published binding before any boundary writes,
        // tool preparation or attempt stamps, including terminal repairs.
        if plan.unsnapshotted {
            report.unsnapshotted += 1;
        }
        if !plan.model_available() {
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::Policy(HoldReason::ModelUnavailable),
            ));
            return;
        }

        // Workspace uncertainty is terminal before replay or spending an attempt.
        let readiness = view::readiness(&events, &reduction);
        if !readiness.protocol_ready {
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::Policy(HoldReason::ProtocolUnavailable),
            ));
            return;
        }
        if expected.is_none() && !self.sources_available(session_id).await {
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::Policy(HoldReason::Incomplete),
            ));
            return;
        }

        if let Some(facts) = reduction.open_run.as_ref() {
            if let Err(reason) = verify_workspace_history(&events.events, facts) {
                // A manual request may not turn a failed preflight into abandonment.
                if manual {
                    report.refused.push((
                        session_id.clone(),
                        ResumeRefusal::WorkspaceUnverified(reason.into()),
                    ));
                    return;
                }
                match crate::session::boundary_repair::repair_boundary(
                    self.event_store.as_ref(),
                    session_id,
                    &reduction,
                    None,
                )
                .await
                {
                    Ok(repair) if repair.deferred == 0 => {
                        self.abandon(
                            session_id,
                            Abandoned::InterruptedRun,
                            Some(&facts.run_id),
                            |_| reason.to_owned(),
                        )
                        .await;
                        report.abandoned += 1;
                        report.refused.push((
                            session_id.clone(),
                            ResumeRefusal::WorkspaceUnverified(reason.into()),
                        ));
                    }
                    Ok(_) => report.busy += 1,
                    Err(error) => report.refused.push((
                        session_id.clone(),
                        ResumeRefusal::BoundaryRepairFailed(error.to_string()),
                    )),
                }
                return;
            }
        }

        // Age limits hold automatic attempts. Earlier stamps do not refresh age.
        let age_ms = now_ms().saturating_sub(last_alive_at(&reduction, run_started));
        // Limits count intent stamps, including dispatches that never started.
        let Some((authority, budget_available)) = self
            .authority_preflight(
                session_id,
                &plan,
                &events.events,
                0..=run_started.seq.saturating_sub(1),
                report,
            )
            .await
        else {
            return;
        };
        if !budget_available {
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::Policy(HoldReason::BudgetExhausted),
            ));
            return;
        }
        let attempt = match attempt_gate(authority, attempts, &self.config, manual, age_ms) {
            AttemptGate::HoldUnspent(reason) => {
                self.hold_unspent(session_id, reason, report);
                return;
            }
            AttemptGate::SettleRefused(reason) => {
                self.settle_refused(
                    session_id,
                    Abandoned::InterruptedRun,
                    reason,
                    report,
                    reduction.open_run.as_ref().map(|o| o.run_id.as_str()),
                )
                .await;
                return;
            }
            AttemptGate::Observe => {
                report.skipped += 1;
                return;
            }
            AttemptGate::Hold(reason) => {
                report
                    .refused
                    .push((session_id.clone(), ResumeRefusal::Policy(reason)));
                return;
            }
            AttemptGate::Stamp(attempt) => attempt,
        };

        if plan.degraded {
            report.degraded += 1;
        }

        // A study owns its pending calls and requires an explicit continuation.
        // Repair the transcript, but never replay a tool or create a new study.
        use crate::config::types::policies::{SessionMode, MODE_SESSION_KEY};
        let research = plan
            .knobs
            .get(MODE_SESSION_KEY)
            .and_then(|id| SessionMode::from_id(id))
            == Some(SessionMode::Research);
        // A submitted native operation has its own receipt. Boundary repair may
        // close the dangling call, but the generic replay driver must not run it.
        use crate::gateway::execution_engine::shell_native::{native_resume, NativeResume};
        let SessionEvent::RunStarted { run_id, .. } = &run_started.event else {
            self.hold_unspent(
                session_id,
                "Missing interrupted run identity".into(),
                report,
            );
            return;
        };
        let native = native_resume(self.session_store.as_ref(), session_id, run_id).await;
        if native == NativeResume::Hold {
            self.hold_unspent(
                session_id,
                "Native operation has no verified continuation".into(),
                report,
            );
            return;
        }
        let reduction = if let NativeResume::Verified(calls) = &native {
            let Some(next) = self
                .answer_verified_calls(session_id, reduction, calls, report)
                .await
            else {
                return;
            };
            next
        } else {
            reduction
        };
        if reduction.unverified_tool_error
            || reduction
                .dangling
                .iter()
                .any(|call| call.denied || call.parked.is_some())
        {
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::Policy(HoldReason::Unverified),
            ));
            return;
        }
        // This is the read-only verification gate for an admitted chat resume.
        // No tool lease or budget is consumed. Each lookup also needs current tool authority.
        let verification = decide(
            &self.config,
            &RecoveryInput {
                kind: RecoveryKind::Chat,
                parent_mode: None,
                parent_paused: false,
                readiness,
                authorized: true,
                capability_generation_current: true,
                lease_valid: !self.is_running(session_id),
                disposition: Disposition::NeedsVerification,
                age_secs: age_ms.max(0) as u64 / 1000,
                attempts,
                manual,
                paused: false,
                budget_available,
            },
        );
        let reduction = if research {
            reduction
        } else {
            let Some(repaired) = self
                .replay_dangling_calls(
                    session_id,
                    reduction,
                    ReplayRunContext::Production {
                        plan: &plan,
                        verification,
                    },
                    report,
                )
                .await
            else {
                return;
            };
            repaired
        };

        // Crash-boundary repair — append a synthetic ToolError for every
        // dangling call THIS reduction names, so the model sees each one
        // answered instead of silently dropped from the replay. The degrade
        // note rides on the first of them.
        // Never synthesize a delivery that would let a model replace an uncertain key.
        let mode = self.config.mode(RecoveryKind::Chat);
        if !research
            && (reduction.unverified_tool_error
                || reduction.dangling.iter().any(|call| {
                    matches!(
                        effect_decision(call.execution, &EffectEvidence::Missing, mode),
                        Decision::Hold(_)
                    )
                }))
        {
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::Policy(HoldReason::Unverified),
            ));
            return;
        }
        match crate::session::boundary_repair::repair_boundary(
            self.event_store.as_ref(),
            session_id,
            &reduction,
            plan.degrade.as_ref(),
        )
        .await
        {
            // A degrade with no dangling call has no repair to ride on. It is
            // still a fact the model needs — the alternative is a run that
            // silently comes back on a different model — so it gets its own
            // carrier rather than being dropped for want of one.
            Ok(repair) => {
                if repair.deferred > 0 {
                    report.busy += 1;
                    return;
                }
                if repair.appended == 0 {
                    if let Some(note) = plan.degrade.as_ref() {
                        self.announce_degrade(session_id, note).await;
                    }
                }
            }
            Err(e) => {
                tracing::warn!(
                    session = ?session_id,
                    error = %e,
                    "resume: boundary repair failed; skipping candidate"
                );
                report.refused.push((
                    session_id.clone(),
                    ResumeRefusal::BoundaryRepairFailed(e.to_string()),
                ));
                return;
            }
        }

        if research {
            self.abandon(
                session_id,
                Abandoned::InterruptedRun,
                reduction.open_run.as_ref().map(|run| run.run_id.as_str()),
                aleph_i18n::notifications::resume_study,
            )
            .await;
            report.abandoned += 1;
            return;
        }

        // Repair can await storage and notifications. A refusal in that interval
        // invalidates even a previously delivered task event.
        if matches!(&native, NativeResume::Verified(_))
            && native_resume(self.session_store.as_ref(), session_id, run_id).await != native
        {
            self.hold_unspent(session_id, "Native continuation withdrawn".into(), report);
            return;
        }

        // §5.1: stamp the intent BEFORE the retrigger. The stamp is what the
        // next boot counts, so a crash anywhere between here and the resumed
        // run's own `RunStarted` (admit / hook / seed) still moves the
        // ratchet. A stamp that did not land is a refusal, not a warning: a
        // retrigger without its stamp is the unbounded loop this closes.
        // The ordinal comes from `attempt_gate`, the same answer the cap
        // check read.
        if let Err(e) = self
            .stamp_resume_attempt(session_id, run_started.seq, attempt)
            .await
        {
            tracing::warn!(
                session = ?session_id,
                error = %e,
                "resume: intent stamp failed; not retriggering"
            );
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::IntentStampFailed(e.to_string()),
            ));
            return;
        }

        // Re-trigger, carrying the plan. `RunRequest.model_override` is the
        // carrier for the model because it never writes back to the session
        // row — the crash-time pin governs THIS run and the `select_model`
        // pick the user made after the crash still governs the next one,
        // which is exactly the promise `select_model` prints to the model.
        match self.retrigger(session_id, &plan).await {
            Ok(()) => report.resumed += 1,
            Err(refusal) => {
                tracing::warn!(
                    session = ?session_id,
                    error = %refusal,
                    "resume: re-trigger failed; skipping candidate"
                );
                report.refused.push((session_id.clone(), refusal));
            }
        }
    }

    // An admitted foreground turn is already going to dispatch. Repair only
    // its interrupted predecessor before the runner reads the conversation.
    pub(crate) async fn answer_online_native(&self, session_id: &SessionId, root: &str) {
        use crate::gateway::execution_engine::shell_native::{native_resume, NativeResume};
        let Some(_slot) = self.try_claim_resume(session_id) else {
            return;
        };
        let Ok(events) = self.event_store.load_recovery_events(session_id).await else {
            return;
        };
        let Ok(reduction) = reduce_recovery_run(&events) else {
            return;
        };
        if reduction.open_run.as_ref().map(|r| r.run_id.as_str()) != Some(root) {
            return;
        }
        if let NativeResume::Verified(calls) =
            native_resume(self.session_store.as_ref(), session_id, root).await
        {
            let mut report = ResumeReport::default();
            if self
                .answer_verified_calls(session_id, reduction, &calls, &mut report)
                .await
                .is_none()
            {
                tracing::warn!("Verified native receipt deferred until boundary recovery");
            }
        }
    }

    async fn answer_verified_calls(
        &self,
        session_id: &SessionId,
        reduction: RunReduction,
        calls: &[String],
        report: &mut ResumeReport,
    ) -> Option<RunReduction> {
        use crate::session::store::RepairWrite;
        let original = reduction.open_run.as_ref()?.seq;
        let mut changed = false;
        for call in &reduction.dangling {
            if !calls.contains(&call.call_id) {
                continue;
            }
            if call.tool_name != "bash"
                || reduction
                    .dangling
                    .iter()
                    .filter(|c| c.call_id == call.call_id)
                    .count()
                    != 1
            {
                self.hold_unspent(session_id, "Ambiguous native receipt".into(), report);
                return None;
            }
            let at = now_ms();
            let answer = SessionEvent::ToolResult {
                turn_id: call.turn_id,
                call_id: call.call_id.clone(),
                output: crate::session::events::ToolOutput {
                    value: serde_json::json!({"status":"verified"}),
                    metadata: Default::default(),
                },
                at,
            };
            match self
                .event_store
                .append_tool_execution_repair(
                    session_id,
                    call.seq,
                    reduction.recovery_cut.map(|cut| cut.retirement_generation),
                    call.execution,
                    &answer,
                    at,
                )
                .await
            {
                Ok(RepairWrite::Deferred) => {
                    report.busy += 1;
                    return None;
                }
                Err(error) => {
                    self.handle_replay_error(session_id, error, report).await;
                    return None;
                }
                Ok(_) => changed = true,
            }
        }
        if !changed {
            return Some(reduction);
        }
        let next = self.reload_replay_reduction(session_id, report).await?;
        if next.open_run.as_ref().map(|run| run.seq) != Some(original)
            || next
                .dangling
                .iter()
                .any(|call| calls.contains(&call.call_id))
        {
            report.busy += 1;
            return None;
        }
        Some(next)
    }

    /// Every reservation uses the cut from which its candidate was derived.
    async fn replay_dangling_calls(
        &self,
        session_id: &SessionId,
        mut reduction: RunReduction,
        context: ReplayRunContext<'_>,
        report: &mut ResumeReport,
    ) -> Option<RunReduction> {
        let Some(preparer) = self.replay_preparer.as_ref() else {
            return Some(reduction);
        };
        let original_run = reduction.open_run.as_ref()?.seq;
        let mut refreshed_stale_cut = false;
        loop {
            let mut refresh = false;
            for candidate in &reduction.replay_candidates {
                let prepared = async { preparer.prepare(session_id, candidate) };
                let mut effect_valid_until_ms = None;
                let prepared = match context {
                    ReplayRunContext::Production { plan, verification } => {
                        let Some(dispatch) = self.admit_replay(session_id, candidate, plan).await
                        else {
                            continue;
                        };
                        let query = preparer.effect_query(session_id, candidate);
                        if let Some(query) = query {
                            let mode = self.config.mode(RecoveryKind::Chat);
                            let decision = |evidence| {
                                effect_decision(ToolExecutionState::Unknown, &evidence, mode)
                            };
                            if verification != Decision::Verify
                                || decision(EffectEvidence::Queryable) != Decision::Verify
                            {
                                continue;
                            }
                            // Pin the publication across lookup. Recapturing a matching descriptor
                            // after a replacement would silently authorize the old provider's proof.
                            let lookup = async {
                                let contract = preparer.capture_contract(candidate)?;
                                if !contract.is_current() {
                                    return None;
                                }
                                Some((contract, query.await))
                            };
                            let Some((contract, proof)) =
                                dispatch.replay_scope(lookup).await.flatten()
                            else {
                                continue;
                            };
                            let Some(current) =
                                self.authorize_replay(session_id, candidate, plan).await
                            else {
                                continue;
                            };
                            if !contract.is_current() {
                                continue;
                            }
                            let evidence = proof.checked(session_id, candidate, now_ms());
                            match decision(evidence) {
                                Decision::Observe if evidence == EffectEvidence::Confirmed => {
                                    // This pass only repairs the original receipt, never the tool or model.
                                    match self
                                        .event_store
                                        .confirm_replay_effect(
                                            session_id,
                                            candidate,
                                            contract.as_ref(),
                                        )
                                        .await
                                    {
                                        Ok(_) => report.effects_confirmed += 1,
                                        Err(error) => {
                                            self.handle_replay_error(session_id, error, report)
                                                .await
                                        }
                                    }
                                    return None;
                                }
                                Decision::Continue
                                    if recovery_budget_available(&current.request) =>
                                {
                                    effect_valid_until_ms = proof.valid_until_ms
                                }
                                _ => continue,
                            }
                        }
                        let Some(prepared) = dispatch.replay_scope(prepared).await else {
                            continue;
                        };
                        prepared
                    }
                    #[cfg(test)]
                    ReplayRunContext::Fixture => prepared.await,
                };
                let ReplayPrepare::Ready(permit) = prepared else {
                    continue;
                };
                let mut claim = match self
                    .event_store
                    .claim_replay_call(session_id, candidate)
                    .await
                {
                    Ok(ReplayClaimResult::Claimed(claim)) => claim,
                    Ok(ReplayClaimResult::Ineligible | ReplayClaimResult::Spent) => continue,
                    Ok(ReplayClaimResult::LeaseHeld) => {
                        report.busy += 1;
                        return None;
                    }
                    Ok(ReplayClaimResult::StaleCut) => {
                        if refreshed_stale_cut {
                            report.busy += 1;
                            return None;
                        }
                        refreshed_stale_cut = true;
                        refresh = true;
                        break;
                    }
                    Err(error) => {
                        self.handle_replay_error(session_id, error, report).await;
                        return None;
                    }
                };
                claim.effect_valid_until_ms = effect_valid_until_ms;
                #[cfg(feature = "test-helpers")]
                if matches!(context, ReplayRunContext::Production { .. }) {
                    crate::session::replay_qa::observe("replay-claim").await;
                }
                let invoked = match context {
                    ReplayRunContext::Production { plan, .. } => {
                        match self.admit_replay(session_id, candidate, plan).await {
                            Some(dispatch) => {
                                let request = &dispatch.request;
                                dispatch
                                    .replay_scope(crate::projects::with_directory_binding(
                                        request.workspace_path().map(std::path::Path::to_path_buf),
                                        crate::gateway::busy_queue::workspace_evidence(request)
                                            .directory_binding(),
                                        permit.invoke(self.event_store.as_ref(), &mut claim),
                                    ))
                                    .await
                                    .unwrap_or(Ok(ReplayInvocation::Refused))
                            }
                            None => Ok(ReplayInvocation::Refused),
                        }
                    }
                    #[cfg(test)]
                    ReplayRunContext::Fixture => {
                        permit.invoke(self.event_store.as_ref(), &mut claim).await
                    }
                };
                let outcome = match invoked {
                    Ok(ReplayInvocation::Outcome(outcome)) => {
                        let authorized = match context {
                            ReplayRunContext::Production { plan, .. } => self
                                .authorize_replay(session_id, candidate, plan)
                                .await
                                .is_some(),
                            #[cfg(test)]
                            ReplayRunContext::Fixture => true,
                        };
                        let event = outcome.deliver(&candidate.dispatch.key, authorized);
                        self.event_store.commit_replay_outcome(&claim, &event).await
                    }
                    Ok(ReplayInvocation::Refused) => {
                        match self.event_store.release_replay_claim(&claim).await {
                            Ok(()) => continue,
                            Err(error) => Err(error),
                        }
                    }
                    Err(error) => Err(error),
                };
                match outcome {
                    Ok(ReplayOutcomeResult::Committed { .. }) => report.replayed += 1,
                    Ok(ReplayOutcomeResult::ClaimLost) => {}
                    Err(error) => {
                        self.handle_replay_error(session_id, error, report).await;
                        return None;
                    }
                }
                refreshed_stale_cut = false;
                refresh = true;
                break;
            }
            if !refresh {
                return Some(reduction);
            }
            let next = self.reload_replay_reduction(session_id, report).await?;
            if next.open_run.as_ref().map(|run| run.seq) != Some(original_run) {
                report.busy += 1;
                return None;
            }
            reduction = next;
        }
    }

    async fn admit_replay(
        &self,
        session_id: &SessionId,
        candidate: &crate::session::replay::ReplayCandidate,
        plan: &ResumePlan,
    ) -> Option<ResumeDispatch> {
        self.authorize_replay(session_id, candidate, plan)
            .await
            .filter(|dispatch| recovery_budget_available(&dispatch.request))
    }

    // Settlement still requires current authority, but never a new spend admission.
    async fn authorize_replay(
        &self,
        session_id: &SessionId,
        candidate: &crate::session::replay::ReplayCandidate,
        plan: &ResumePlan,
    ) -> Option<ResumeDispatch> {
        use crate::session::tool_execution::ReplayAttestation;
        let (owner_user_id, scope_id, evidence) = match &candidate.attestation {
            ReplayAttestation::V1 {
                owner_user_id,
                scope_id,
                project_root,
                ..
            } => (
                owner_user_id,
                scope_id,
                crate::session::events::WorkspaceEvidence::legacy(project_root.as_deref()),
            ),
            ReplayAttestation::V2 {
                owner_user_id,
                scope_id,
                workspace_evidence,
                ..
            } => (owner_user_id, scope_id, workspace_evidence.clone()),
            ReplayAttestation::Unsupported => return None,
        };
        evidence.verified_path().ok()?;
        let dispatch = self.build_resume_request(session_id, plan).await.ok()?;
        let request = &dispatch.request;
        let scope = crate::gateway::execution_engine::request_scope(request)?;
        if &scope.owner_user_id != owner_user_id
            || &scope.scope.render() != scope_id
            || crate::gateway::busy_queue::workspace_evidence(request) != evidence
            || request
                .metadata
                .get(crate::gateway::execution_engine::AUTHOR_USER_KEY)
                .is_some_and(|author| author != owner_user_id)
            || !dispatch
                .replay_scope(self.execution_adapter.allows_recovery_tool(
                    request,
                    &dispatch.agent,
                    &candidate.tool_name,
                ))
                .await?
        {
            return None;
        }
        Some(dispatch)
    }

    async fn reload_replay_reduction(
        &self,
        session_id: &SessionId,
        report: &mut ResumeReport,
    ) -> Option<RunReduction> {
        let events = match self.event_store.load_recovery_events(session_id).await {
            Ok(events) => events,
            Err(SessionError::UndecodableRecord(record)) => {
                self.refuse_log(session_id, LogContradiction::from(&record), report);
                return None;
            }
            Err(error) => {
                self.refuse_replay(session_id, error, report);
                return None;
            }
        };
        match reduce_recovery_run(&events) {
            Ok(reduction) => Some(reduction),
            Err(contradiction) => {
                self.refuse_log(session_id, contradiction, report);
                None
            }
        }
    }

    async fn handle_replay_error(
        &self,
        session_id: &SessionId,
        error: SessionError,
        report: &mut ResumeReport,
    ) {
        if matches!(&error, SessionError::AppendOutcomeUnknown(_)) {
            self.reload_replay_reduction(session_id, report).await;
        }
        self.refuse_replay(session_id, error, report);
    }

    /// Report a failed replay operation under the boundary repair refusal.
    fn refuse_replay(&self, session_id: &SessionId, e: SessionError, report: &mut ResumeReport) {
        report.refused.push((
            session_id.clone(),
            ResumeRefusal::BoundaryRepairFailed(e.to_string()),
        ));
    }

    /// The Clean arm's second question, and the whole question for a session
    /// with no markers: is there a user message nobody answered (§5.2)?
    ///
    /// One bounded read past the last `RunFinished` the markers carry (the
    /// whole log when they carry none) — past the last FINISH, not the last
    /// marker: a previous boot's stamp is a marker too, and a read that began
    /// after it would never see the message it stamped, so the seed would
    /// hide behind its own stamp on every later boot. The markers before that
    /// finish plus the tail, filtered to what `reduce_disposition` accepts,
    /// are handed to the reducer so the derivation stays its own.
    ///
    /// Returns whether an unanswered tail was found (and acted on, or refused
    /// for a reason the report names) — `false` means "answered, or nothing
    /// there", which the caller files under `skipped` or not at all.
    async fn check_unanswered(
        &self,
        session_id: &SessionId,
        markers: &[SessionEventRecord],
        manual: bool,
        report: &mut ResumeReport,
    ) -> bool {
        if !unanswered_eligible(session_id) {
            return false;
        }
        let from = markers
            .iter()
            .rev()
            .find(|m| matches!(m.event, SessionEvent::RunFinished { .. }))
            .map(|m| m.seq + 1);
        let tail = self
            .event_store
            .load_events_range(session_id, from, None)
            .await;
        // Steering needs the original seed and parent run before the last finish.
        let needs_parent = from.is_some()
            && desktop_key(session_id)
            && tail.as_ref().is_ok_and(|rows| {
                rows.iter().any(|row| {
                    matches!(
                        &row.event,
                        SessionEvent::SeedProvenance { handoff: Some(proof), .. }
                            if proof.input == HandoffInput::Steering
                    )
                })
            });
        let (from, tail) = if needs_parent {
            (None, self.event_store.load_all_events(session_id).await)
        } else {
            (from, tail)
        };
        let tail = match tail {
            Ok(tail) => tail,
            // A row this build cannot decode: the log refused to be read,
            // under the same kind every other face names for it.
            Err(SessionError::UndecodableRecord(u)) => {
                self.refuse_log(session_id, LogContradiction::from(&u), report);
                return true;
            }
            // Not `BoundaryRepairFailed`: no repair was attempted. The answer
            // is "I cannot tell whether the last message was answered", and
            // the refusal says exactly that.
            Err(e) => {
                tracing::warn!(
                    session = ?session_id,
                    error = %e,
                    "resume: tail read failed; cannot tell whether the last message was answered"
                );
                report.refused.push((
                    session_id.clone(),
                    ResumeRefusal::TailReadFailed(e.to_string()),
                ));
                return true;
            }
        };
        let mut bearing: Vec<SessionEventRecord> = markers
            .iter()
            .filter(|m| from.is_some_and(|f| m.seq < f))
            .cloned()
            .collect();
        bearing.extend(
            tail.into_iter()
                .filter(|r| is_disposition_bearing(&r.event)),
        );
        match reduce_disposition(&bearing) {
            Ok(RunDisposition::Unanswered { user_seq, attempts }) => {
                self.handle_unanswered(session_id, user_seq, &bearing, attempts, manual, report)
                    .await;
                true
            }
            Ok(RunDisposition::Clean) => false,
            // Unreachable by construction: every caller reaches here with a
            // marker slice that reduced `Clean`, and the tail past the last
            // finish holds no `RunStarted`. Spelled out rather than folded
            // into "answered": a slice that says otherwise is worth a line.
            Ok(RunDisposition::Interrupted { .. }) => {
                tracing::warn!(
                    session = ?session_id,
                    "resume: the message tail reads as interrupted after the marker slice read clean; leaving it to the marker scan"
                );
                false
            }
            Err(c) => {
                self.refuse_log(session_id, c, report);
                true
            }
        }
    }

    /// `Interrupted` minus the boundary repair: nothing dangled, so nothing is
    /// owed a receipt; recency is the message's own recording time. No
    /// `RunStarted` ever froze an envelope or a telecom provenance marker for
    /// this tail, so the typed origin comes from the seed's own
    /// [`SessionEvent::SeedProvenance`] carrier (`restore`, derived by
    /// `unanswered_seed_provenance`): `Ordinary` resumes as before, `Public`
    /// is re-stamped on the request, and anything unproven (a seed written
    /// before the carrier existed, an unreadable one) is REFUSED before
    /// authority, the attempt gate or the stamp, writing nothing. Automatic
    /// age and attempt limits hold the seed for explicit continuation.
    async fn handle_unanswered(
        &self,
        session_id: &SessionId,
        user_seq: EventSeq,
        bearing: &[SessionEventRecord],
        attempts: u32,
        manual: bool,
        report: &mut ResumeReport,
    ) {
        if let Some(refusal) = selection_refusal(bearing, user_seq) {
            report.refused.push((session_id.clone(), refusal));
            return;
        }
        let marker = crate::session::reduction::unanswered_seed_marker(bearing, user_seq);
        if matches!(marker, Some(SessionEvent::SeedProvenance { loop_wakeup: Some(origin), .. })
            if origin.key.session_id == session_id.to_key_string())
        {
            report.delegated += 1;
            return;
        }
        let provenance = unanswered_seed_provenance(bearing, user_seq).restore();
        if self.defer_if_running(session_id, report) {
            return;
        }
        // The message's own recording time dates it. A record this
        // reducer named but the slice does not hold, or one recorded
        // at 0, is an unknown age — not "now" and not "forever ago".
        let user_at = bearing
            .iter()
            .find(|r| r.seq == user_seq)
            .map(|r| r.created_at_ms)
            .filter(|&at| at > 0);
        let Some(user_at) = user_at else {
            tracing::warn!(
                session = ?session_id,
                user_seq,
                "resume: unanswered message has no usable recording time; its age is unknown, leaving it alone"
            );
            report.skipped_unknown_age += 1;
            return;
        };
        let age_ms = now_ms().saturating_sub(user_at);
        if let Err(refusal) = gate_provenance(Some(&provenance)) {
            tracing::warn!(
                session = ?session_id,
                user_seq,
                reason = refusal.reason(),
                "resume: unanswered message has no provable telecom provenance; leaving it untouched"
            );
            report.refused.push((session_id.clone(), refusal));
            return;
        }
        let Some(facts) = unanswered_run(bearing, user_seq) else {
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::Policy(HoldReason::SeedConfirmationRequired),
            ));
            return;
        };
        let plan = plan_resume(
            Some(&facts),
            crate::providers::session_model_handle::pinnable_providers().as_ref(),
            &|path| path.is_dir(),
        );
        if !plan.model_available() {
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::Policy(HoldReason::ModelUnavailable),
            ));
            return;
        }
        if plan.degraded || verify_workspace_history(bearing, &facts).is_err() {
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::WorkspaceUnverified(
                    "Verify the original submission directory.".into(),
                ),
            ));
            return;
        }
        let Ok(events) = self.event_store.load_recovery_events(session_id).await else {
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::Policy(HoldReason::Incomplete),
            ));
            return;
        };
        if !reduce_recovery_run(&events).is_ok_and(|r| {
            matches!(r.disposition,RunDisposition::Unanswered {user_seq:seq,attempts:n} if seq==user_seq && n==attempts)
            && unanswered_run(&events.events,user_seq).as_ref()==Some(&facts)
            && verify_workspace_history(&events.events,&facts).is_ok()
            && view::readiness(&events,&r).protocol_ready && r.contradictions.is_empty()
            && !r.unverified_tool_error && r.dangling.is_empty()
        }) || !self.sources_available(session_id).await {
            report.refused.push((session_id.clone(),ResumeRefusal::Policy(HoldReason::Incomplete)));
            return;
        }
        let Some((authority, budget_available)) = self
            .authority_preflight(session_id, &plan, bearing, user_seq..=user_seq, report)
            .await
        else {
            return;
        };
        if !budget_available {
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::Policy(HoldReason::BudgetExhausted),
            ));
            return;
        }
        let attempt = match attempt_gate(authority, attempts, &self.config, manual, age_ms) {
            AttemptGate::HoldUnspent(reason) => {
                self.hold_unspent(session_id, reason, report);
                return;
            }
            AttemptGate::SettleRefused(reason) => {
                self.settle_refused(
                    session_id,
                    Abandoned::UnansweredMessage,
                    reason,
                    report,
                    None,
                )
                .await;
                return;
            }
            AttemptGate::Observe => {
                report.skipped += 1;
                return;
            }
            AttemptGate::Hold(reason) => {
                report
                    .refused
                    .push((session_id.clone(), ResumeRefusal::Policy(reason)));
                return;
            }
            AttemptGate::Stamp(attempt) => attempt,
        };
        if let Err(e) = self
            .stamp_resume_attempt(session_id, user_seq, attempt)
            .await
        {
            tracing::warn!(
                session = ?session_id,
                error = %e,
                "resume: intent stamp failed; not retriggering the unanswered message"
            );
            report.refused.push((
                session_id.clone(),
                ResumeRefusal::IntentStampFailed(e.to_string()),
            ));
            return;
        }
        match self.retrigger(session_id, &plan).await {
            Ok(()) => report.resumed += 1,
            Err(refusal) => {
                tracing::warn!(
                    session = ?session_id,
                    error = %refusal,
                    "resume: re-trigger of the unanswered message failed"
                );
                report.refused.push((session_id.clone(), refusal));
            }
        }
    }

    /// Fire-time authority for this session, asked before any attempt is
    /// spent: the durable row's owner (no author rides a resume — see
    /// `retrigger`). An unreadable row is `Unknown` (R-a), never "no owner".
    async fn authority_preflight(
        &self,
        session_id: &SessionId,
        plan: &ResumePlan,
        events: &[SessionEventRecord],
        input_range: std::ops::RangeInclusive<EventSeq>,
        report: &mut ResumeReport,
    ) -> Option<(crate::gateway::fire_gate::FireVerdict, bool)> {
        use crate::gateway::fire_gate::FireVerdict;
        let row = match self.session_store.get_metadata(session_id).await {
            Err(e) => {
                return Some((
                    FireVerdict::Unknown(format!("session row unreadable: {e}")),
                    true,
                ))
            }
            Ok(row) => row,
        };
        let verdict = crate::gateway::fire_gate::session_may_act(row.as_ref());
        if matches!(verdict, FireVerdict::Proceed) {
            // Check before boundary repair and attempt stamping. Rebuild again at
            // dispatch so a grant or project change during repair is observed.
            let proof = if desktop_key(session_id)
                || plan.handoff.is_some()
                || (plan.workspace.is_some()
                    && plan.knobs.contains_key(crate::projects::DIRECTORY_KEY))
            {
                self.build_resume_request(session_id, plan)
                    .await
                    .and_then(|dispatch| dispatch.verify_seed(events, input_range))
            } else {
                require_workspace_proof(plan, row.as_ref())
            };
            if let Err(refusal) = proof {
                report.refused.push((session_id.clone(), refusal));
                return None;
            }
        }
        let budget_available =
            !matches!(verdict, FireVerdict::Proceed) || plan.budget_available(row.as_ref());
        Some((verdict, budget_available))
    }
    /// [`AttemptGate::HoldUnspent`]: report it, write nothing.
    fn hold_unspent(&self, session_id: &SessionId, reason: String, report: &mut ResumeReport) {
        tracing::warn!(
            session = ?session_id,
            reason = %reason,
            "resume: fire-time authority unknown; leaving the candidate untouched (no attempt spent)"
        );
        report
            .refused
            .push((session_id.clone(), ResumeRefusal::AuthorityUnknown(reason)));
    }

    /// [`AttemptGate::SettleRefused`]: close the run once and record it (see
    /// [`record_refused_settle`]). No intent stamp is written. The full reason
    /// — the person, deactivated or gone — goes to the log and the report;
    /// the conversation reads only the private sentence.
    async fn settle_refused(
        &self,
        session_id: &SessionId,
        what: Abandoned,
        reason: String,
        report: &mut ResumeReport,
        closes: Option<&str>,
    ) {
        tracing::warn!(
            session = ?session_id,
            reason = %reason,
            "resume: fire-time authority refused; settling the candidate (no attempt spent)"
        );
        let _ = record_refused_settle(session_id, &reason, report);
        self.abandon(session_id, what, closes, REFUSED_SETTLE_NOTICE)
            .await;
    }

    /// Terminate an abandoned candidate honestly: emit `RunFinished {
    /// Abandoned }` so the run is not re-scanned on the next boot, block any
    /// active goal in the session (its crash recovery hangs ENTIRELY on this
    /// coordinator's retrigger→post_run chain — abandoning severs it, so an
    /// Active goal would otherwise lie in `goal(list)` forever), and say so
    /// to the user — in-band, after the closer, and on the origin channel.
    /// Every step is best-effort and independent — except the in-band note,
    /// which waits for its closer (below); a failed marker append must not
    /// silence the channel notice.
    ///
    /// Deliberately does NOT touch loop state: loops are process-memory and
    /// the registry is empty at boot; "stopping" one here could only misfire
    /// against a loop the user started while the scan was still running.
    ///
    /// `what` names the thing being given up on — the two arms write the
    /// same closer but must not say the same sentence to the user.
    ///
    /// `closes` is the open run's own id when there is one — the same
    /// derivation `marker_balance` and `boundary_repair` use — so a by-id
    /// reader pairs the closer with its opener. The unanswered arm has no open
    /// run (it gives up on a user message nobody answered), so its closer keeps
    /// a synthesized id that pairs with nothing, by design.
    async fn abandon(
        &self,
        session_id: &SessionId,
        what: Abandoned,
        closes: Option<&str>,
        reason: impl Fn(aleph_i18n::Locale) -> String + Send + Sync,
    ) {
        let ev = SessionEvent::RunFinished {
            run_id: closes.map_or_else(
                || format!("abandoned-{}", uuid::Uuid::new_v4()),
                str::to_string,
            ),
            outcome: RunOutcome::Abandoned,
            at: now_ms(),
        };
        let closed = match self.next_seq(session_id).await {
            Ok(seq) => match self
                .event_store
                .append(session_id, seq, &ev, now_ms())
                .await
            {
                Ok(()) => true,
                Err(SessionError::ReplayInProgress) => return,
                Err(e) => {
                    tracing::warn!(session = ?session_id, error = %e, "resume: abandon marker append failed");
                    false
                }
            },
            Err(e) => {
                // Don't fabricate seq 1 on a read error — that would append the
                // abandon marker at the head and overwrite the genuine first
                // event. Skip the best-effort marker; the next boot re-abandons.
                tracing::warn!(session = ?session_id, error = %e, "resume: abandon seq allocation failed; skipping marker");
                false
            }
        };

        self.notify_abandoned(session_id, what, reason, closed)
            .await;
    }

    async fn notify_abandoned(
        &self,
        session_id: &SessionId,
        what: Abandoned,
        reason: impl Fn(aleph_i18n::Locale) -> String + Send + Sync,
        closed: bool,
    ) {
        // Scope the block to goals whose recovery actually hung on THIS
        // crashed run: Active-pursuit, not parked on a task barrier (those are
        // woken by GoalWakeService, and a passive goal never depended on the
        // continuation chain). A healthy parked or interactive goal must not
        // be collateral-blocked by an unrelated abandoned run.
        let goal_blocked = crate::gateway::continuation_lifecycle::block_abandonable_session_goal(
            &session_id.to_key_string(),
            &what.goal_note(&reason(aleph_i18n::Locale::En)),
        );

        // One sentence, derived once, for both faces it reaches.
        // The system event can re-enter model context. Keep its historical bytes
        // independent of the locale used for the outgoing channel notice.
        let render = |locale| {
            let mut text = what.notice(&reason(locale), locale);
            if goal_blocked {
                text.push_str(&aleph_i18n::notifications::goal_blocked(locale));
            }
            text
        };
        if closed {
            if let Err(e) = self
                .system_note(session_id, render(aleph_i18n::Locale::En))
                .await
            {
                tracing::warn!(session = ?session_id, error = %e, "resume: abandon note append failed");
            }
        }

        // One-line origin notice, mirroring `retrigger`'s fanout resolution.
        // Panel-only sessions (`gui:chat`) have no origin route and rely on
        // the in-band note and the stored blocked note; a missing agent cannot
        // be routed for at all (same documented limitation as the engine's
        // agent-miss branch).
        if let Some(reg) = crate::gateway::event_emitter::origin_fanout::channel_registry() {
            if let Some(agent) = self.agent_registry.get(session_id.agent_id()).await {
                if let Some((channel, conversation)) = agent.origin_route(session_id).await {
                    let msg = crate::gateway::channel::OutboundMessage::text(
                        conversation,
                        render(crate::gateway::i18n::delivery_locale()),
                    );
                    // Keep the nested channel delivery and hook stack out of
                    // the resume handlers' Send checks.
                    use futures::FutureExt;
                    if let Err(e) = reg
                        .send(&crate::gateway::channel::ChannelId::new(channel), msg)
                        .boxed()
                        .await
                    {
                        tracing::warn!(session = ?session_id, error = %e, "resume: abandon notice delivery failed");
                    }
                }
            }
        }
    }

    /// Allocate the next append seq for a session.
    ///
    /// Propagates read errors rather than defaulting to `1`: a transient
    /// `load_head_seq` failure is indistinguishable from an empty session, and
    /// guessing `1` for a non-empty session would collide with / overwrite its
    /// first event.
    async fn next_seq(
        &self,
        session_id: &SessionId,
    ) -> Result<u64, crate::session::service::SessionError> {
        Ok(self.event_store.load_head_seq(session_id).await? + 1)
    }

    /// §5.1: write the intent BEFORE the action. `append` (A1) makes this a
    /// Barrier commit, so a crash one instruction later still counts.
    ///
    /// `target` is the seq of the `RunStarted` being resumed, or of the
    /// unanswered `UserMessage` being retried (§5.2); `attempt` is this
    /// stamp's ordinal for that target (the reducer counts the stamps, not
    /// this number — the number is for the operator reading the log).
    async fn stamp_resume_attempt(
        &self,
        session_id: &SessionId,
        target: EventSeq,
        attempt: u32,
    ) -> Result<(), crate::session::service::SessionError> {
        let seq = self.next_seq(session_id).await?;
        self.event_store
            .append(
                session_id,
                seq,
                &SessionEvent::ResumeAttempted { target, attempt },
                now_ms(),
            )
            .await
    }

    /// Tell the model what this resume gave up, when there was no dangling
    /// call for the note to ride on.
    ///
    /// Best-effort: a failed append leaves the run resumable, and refusing to
    /// resume because a *notice* could not be written would trade a whole
    /// recovered conversation for a sentence.
    async fn announce_degrade(
        &self,
        session_id: &SessionId,
        note: &crate::session::boundary_repair::DegradeNote,
    ) {
        if let Err(e) = self.system_note(session_id, note.sentence.clone()).await {
            tracing::warn!(session = ?session_id, error = %e, "resume: degrade notice append failed");
        }
    }

    /// The one way this coordinator says something in-band: a `SystemMessage`
    /// appended at the head of the session's log, then the projector asked to
    /// paint it now rather than at the next boot's reconcile. Never a direct
    /// write into `messages` — that table has one writer, the projector, and
    /// a second one is how a boot notice used to reach the transcript without
    /// ever reaching the log.
    ///
    /// A fresh turn id: whatever turn was open when the process died is over,
    /// and this sentence is about what happens next, not about that turn.
    ///
    /// `Err` means the event did not land — the caller decides what that
    /// costs. A repaint that could not be delivered is only logged: the event
    /// is durable, and the transcript catches up at the next reconcile.
    async fn system_note(
        &self,
        session_id: &SessionId,
        content: String,
    ) -> Result<(), SessionError> {
        let seq = self.next_seq(session_id).await?;
        let ev = SessionEvent::SystemMessage {
            turn_id: crate::session::events::TurnId::new_v4(),
            content,
            at: now_ms(),
        };
        self.event_store
            .append(session_id, seq, &ev, now_ms())
            .await?;
        if let Some(projector) = crate::gateway::session_projector::global_message_projector() {
            let repaint = projector.request_repair(session_id).await;
            // A whole-session pass: it also stamps and bills every finished
            // run on this session whose meta never landed (a run this
            // coordinator closes as `Abandoned` is one), and that happens
            // after the reconciler's boot line was printed, so it is said
            // here.
            if repaint.stamps_synthesized > 0 {
                tracing::info!(
                    session = ?session_id,
                    seq,
                    stamps_synthesized = repaint.stamps_synthesized,
                    usage_rebilled = repaint.usage_rebilled,
                    "resume: repaint stamped finished runs whose meta never landed"
                );
            }
            if repaint.errored || repaint.legacy {
                tracing::warn!(
                    session = ?session_id,
                    seq,
                    errored = repaint.errored,
                    legacy = repaint.legacy,
                    stamps_synthesized = repaint.stamps_synthesized,
                    "resume: system note appended but not painted into the transcript yet"
                );
            }
        }
        Ok(())
    }

    /// §8.2(b): examine every Main-lane task row the engine wrote before a
    /// seed that may never have reached the log, and stamp each one so it is
    /// examined exactly once.
    ///
    /// The row's `id` is the gateway `run_id`, which is NOT the `RunStarted`
    /// run id, so "no events for this task" is derived by TIME: a
    /// `UserMessage` recorded at or after the row's `created_at` means the
    /// seed landed. Three arms, one stamp:
    ///
    /// * the session has an open run, or the seed landed — the resume arm
    ///   owns it; nothing to say;
    /// * neither, and the row carries a prompt — the message is gone, and the
    ///   user is told to re-send it, once;
    /// * neither, and the prompt is empty — a resume re-trigger's own row
    ///   (`retrigger` sends `input: ""`); there is no message to re-send.
    ///
    /// A log this build cannot read or the reducer refuses is NOT stamped:
    /// the doctor is its exit, and the age window bounds how often it is
    /// re-asked.
    async fn adjudicate_orphaned_tasks(&self, report: &mut ResumeReport) {
        let Some(db) = self.state_database.as_ref() else {
            return;
        };
        let window = i64::try_from(self.config.max_age_secs).unwrap_or(i64::MAX);
        let since = (now_ms() / 1000).saturating_sub(window);
        let rows = match db.unadjudicated_interrupted_tasks(since).await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!(error = %e, "resume: orphaned task rows unreadable");
                return;
            }
        };
        for task in rows {
            // `from_key_string`, not `parse`: this is a key somebody else
            // PERSISTED, so it must accept every spelling the store ever
            // wrote — `parse` alone rejects the legacy form, and the oldest
            // conversations are exactly the ones that carry it.
            let Some(key) = SessionId::from_key_string(&task.parent_session_id) else {
                tracing::warn!(
                    task_id = %task.id,
                    session = %task.parent_session_id,
                    "resume: orphaned task has an unparseable session key"
                );
                continue;
            };
            let Ok(events) = self.event_store.load_all_events(&key).await else {
                continue;
            };
            let Ok(reduction) = reduce_run(&events) else {
                continue;
            };
            let open = !matches!(reduction.disposition, RunDisposition::Clean);
            let seed_floor_ms = task.created_at.saturating_mul(1000);
            let seeded = events.iter().any(|r| {
                matches!(r.event, SessionEvent::UserMessage { .. })
                    && r.created_at_ms >= seed_floor_ms
            });
            if !open && !seeded && !task.task_prompt.trim().is_empty() {
                match self
                    .system_note(&key, lost_input_notice(task.created_at, &task.task_prompt))
                    .await
                {
                    Ok(()) => {
                        tracing::info!(
                            task_id = %task.id,
                            session = ?key,
                            "resume: a message was lost before it was recorded; the user was asked to re-send it"
                        );
                        report.notified += 1;
                    }
                    Err(e) => {
                        // Not stamped: the next boot tries again, within the window.
                        tracing::warn!(task_id = %task.id, session = ?key, error = %e, "resume: lost-input notice append failed");
                        continue;
                    }
                }
            }
            if let Err(e) = db.mark_task_adjudicated(&task.id, now_ms()).await {
                tracing::warn!(task_id = %task.id, error = %e, "resume: adjudicated stamp failed");
            }
        }
    }

    async fn close_fast_command(
        &self,
        session_id: &SessionId,
        plan: &ResumePlan,
        reduction: &RunReduction,
        head: EventSeq,
    ) -> Result<(), ResumeRefusal> {
        let facts = reduction
            .open_run
            .as_ref()
            .ok_or_else(|| ResumeRefusal::AuthorityRefused("Missing command opening.".into()))?;
        let workspace = facts.workspace_evidence.clone().unwrap_or_else(|| {
            crate::session::events::WorkspaceEvidence::legacy(facts.project_root.as_deref())
        });
        workspace
            .verified_path()
            .map_err(|reason| ResumeRefusal::WorkspaceUnverified(reason.into()))?;
        self.authorize_resume(session_id, plan).await?;
        let store = self.event_store.as_ref();
        let failed = |error: SessionError| ResumeRefusal::BoundaryRepairFailed(error.to_string());
        let repair =
            crate::session::boundary_repair::repair_boundary(store, session_id, reduction, None)
                .await
                .map_err(failed)?;
        if repair.deferred != 0 {
            return Err(ResumeRefusal::BoundaryRepairFailed(
                "The command is still in progress.".into(),
            ));
        }
        // Append relative to the verified snapshot so a racing input wins the sequence.
        let next = head
            .saturating_add(repair.appended_rows as u64)
            .saturating_add(1);
        let finish = SessionEvent::RunFinished {
            run_id: facts.run_id.clone(),
            outcome: RunOutcome::Abandoned,
            at: now_ms(),
        };
        store
            .append(session_id, next, &finish, now_ms())
            .await
            .map_err(failed)?;
        self.notify_abandoned(
            session_id,
            Abandoned::InterruptedRun,
            aleph_i18n::notifications::resume_fast_command,
            true,
        )
        .await;
        Ok(())
    }

    /// Re-trigger an interrupted run. Resolves the agent from the session
    /// key, builds a `RunRequest` with `metadata["resume"] = "true"` (the
    /// engine→orchestrator boundary converts that into `FlowInput::Resume`,
    /// which skips re-seeding), and dispatches it through the same
    /// `ExecutionAdapter` cron / heartbeat use.
    ///
    /// Takes no `max_concurrent` permit of its own: the caller already holds
    /// one for the whole resume (see `semaphore`), and a nested acquire here
    /// deadlocks as soon as `max_concurrent` candidates each hold a permit
    /// and wait for a second.
    async fn build_resume_request(
        &self,
        session_id: &SessionId,
        plan: &ResumePlan,
    ) -> Result<ResumeDispatch, ResumeRefusal> {
        if plan
            .handoff
            .as_ref()
            .is_some_and(|proof| proof.input == HandoffInput::FastCommand)
        {
            return Err(ResumeRefusal::AuthorityRefused(FAST_COMMAND_NOTICE.into()));
        }
        self.authorize_resume(session_id, plan).await
    }

    async fn authorize_resume(
        &self,
        session_id: &SessionId,
        plan: &ResumePlan,
    ) -> Result<ResumeDispatch, ResumeRefusal> {
        let workspace_override = plan.workspace.clone();
        let (turn, agent) = restore_turn(
            &self.session_store,
            &self.agent_registry,
            session_id,
            plan.handoff.as_ref(),
        )
        .await
        .map_err(|error| match error {
            HandoffError::Unavailable if !desktop_key(session_id) => ResumeRefusal::AgentMissing,
            HandoffError::Unavailable => ResumeRefusal::AuthorityUnknown(
                "Cannot verify the saved chat or its registered agent.".into(),
            ),
            HandoffError::Conflict => ResumeRefusal::AuthorityRefused(
                "The saved chat assignment is missing or no longer matches.".into(),
            ),
            HandoffError::Forbidden | HandoffError::Blocked(_) => ResumeRefusal::AuthorityRefused(
                "The original owner is no longer authorized to run this chat with that agent."
                    .into(),
            ),
        })?;

        // The durable row is both the scope source and the authority owner.
        // Unreadable = "I do not know whose run this is" (R-a): refuse THIS
        // attempt rather than resume it unscoped as operator. Both callers
        // already asked authority before spending the attempt
        // (`authority_preflight` → `attempt_gate`); this is the backstop for
        // an answer that changed in between, and the one that stamps.
        let row = self
            .session_store
            .get_metadata(session_id)
            .await
            .map_err(|e| ResumeRefusal::AuthorityUnknown(format!("session row unreadable: {e}")))?;
        let mut metadata = resume_metadata(workspace_override.as_deref(), row.as_ref());
        self.stamp_origin_identity(&agent, session_id, &mut metadata)
            .await;
        // ④ The crashed run's knobs. `extend` after the identity stamp so a
        // replayed knob can never overwrite the caller-role / scope keys the
        // stamp exists to restore — the knob keys are disjoint from those, and
        // this ordering keeps that true by construction rather than by
        // inspection.
        metadata.extend(plan.knobs.iter().map(|(k, v)| (k.clone(), v.clone())));
        // Fire-time authority (round 11, N8), resolved LAST so its stamp is
        // the final word on scope / author / role: the session owner's
        // CURRENT status and role, not whatever was true when the run crashed.
        let mut request = admit_resume(
            |subject| crate::scope::authority::resolve(&subject),
            crate::gateway::security::store::slot::multi_user,
            row.as_ref(),
            metadata,
            session_id,
            workspace_override,
            plan.model_override.clone(),
            plan,
        )?;
        crate::gateway::execution_engine::bind_worktree_run(&mut request)
            .await
            .map_err(|e| ResumeRefusal::WorkspaceUnverified(e.to_string()))?;
        // A fresh row or a project-room redirect must not retarget a personal admission.
        if let Some(turn) = &turn {
            if crate::gateway::execution_engine::request_scope(&request)
                != Some(crate::scope::ScopeAttribution::personal(
                    &turn.owner_user_id,
                ))
            {
                return Err(ResumeRefusal::AuthorityRefused(
                    "The recovered chat's execution scope changed.".into(),
                ));
            }
        }
        Ok(ResumeDispatch {
            request,
            agent,
            turn,
        })
    }

    async fn retrigger(
        &self,
        session_id: &SessionId,
        plan: &ResumePlan,
    ) -> Result<(), ResumeRefusal> {
        let ResumeDispatch {
            request,
            agent,
            turn,
        } = self.build_resume_request(session_id, plan).await?;
        let agent_id = agent.id();
        // A replayed `/btw` stamp makes this resume a side question; the
        // emitter choice below depends on it.
        let is_side_question = request
            .metadata
            .contains_key(crate::gateway::btw::BTW_METADATA_KEY);

        // Broadcast the recovered run live (Panel / CLI / `aleph watch`) on
        // the bus. Same two arms as `execute::spawn_continuation_run` and
        // `handlers::agent`.
        //
        // This is not cosmetic. `SessionRunRegistry::try_claim` broadcasts
        // `RunningSetChanged` unconditionally, so the sidebar shows the session
        // as running the moment the resume claims its slot — while a bare
        // collector emits no `RunAccepted`, and `RunAccepted` is both the seed
        // `event_visibility` needs to resolve every later frame of that run AND
        // the only carrier of the `run_id` that `chat.abort` / `agent.cancel`
        // require. A crash-recovered long run was therefore visibly running and
        // unstoppable from every UI until it finished or the daemon was killed
        // again. (That is also why the bus is a mandatory constructor
        // parameter: the collect-and-drop shape must not be constructible.)
        let base: Arc<dyn crate::gateway::event_emitter::EventEmitter + Send + Sync> = Arc::new(
            crate::gateway::event_emitter::GatewayEventEmitter::new(Arc::clone(&self.event_bus)),
        );
        let emitter = retrigger_emitter(
            base,
            crate::gateway::event_emitter::origin_fanout::channel_registry(),
            agent.origin_route(session_id),
            is_side_question,
        )
        .await;

        if !recovery_budget_available(&request) {
            return Err(ResumeRefusal::Policy(HoldReason::BudgetExhausted));
        }
        tracing::info!(session = ?session_id, agent_id, "resume: re-triggering interrupted run");

        AdmittedTurn::scope(
            turn,
            request.run_id.clone(),
            self.execution_adapter.execute(request, agent, emitter),
        )
        .await
        .map_err(|e| ResumeRefusal::RetriggerFailed(format!("resume execute failed: {e}")))
    }

    /// Re-derive the run identity the session's origin channel imposes.
    ///
    /// A resumed run used to be born with `{resume, project_root}` and nothing
    /// else, and both of the missing keys fail OPEN: `role_is_operator(None)`
    /// is `true` (`tools/turn_context.rs`), so the config-tool gate waves the
    /// run through, and an absent channel `ToolPermissionsConfig` merges no deny
    /// layer. A killed daemon restarting therefore resurrected a Chat-tier
    /// Telegram run as an unwatched **operator** with no deny layer — the exact
    /// bug class `execute::carry_policy_metadata` exists to prevent for the
    /// continuation path.
    ///
    /// The stamp is the shared `channel_policy::system_continuation_identity`:
    /// a `guest` role FLOOR (a boot resume is unattended — never silently
    /// operator, even for a `Config`-tier channel) PLUS the origin channel's
    /// live `tool_permissions` deny layer, read from the process-global
    /// channel-config snapshot. Historically this path threaded its own config
    /// map that was never wired, so it ran at guest with NO deny layer; the
    /// shared snapshot keeps the guest floor unchanged and adds the missing deny
    /// layer. An unknown / unconfigured channel (snapshot miss) resolves to
    /// guest + no deny — the same fail-closed default `channel_run_identity`
    /// pins for a live message.
    ///
    /// No routable origin (the Panel's `gui:chat`, or a session whose origin
    /// conversation was never captured) ⇒ mark the run `unattended`: nobody is
    /// there to answer an approval card raised by a run a boot scan re-triggered,
    /// so confirm-gated tools must fail closed instead of publishing into the
    /// void and parking on the 120 s approval timeout. A run that DOES carry a
    /// full origin route keeps it — its approval is genuinely deliverable and the
    /// human on the other end can `/approve`. Same rule, same reasons, as
    /// `tasks::cron::executor::build_cron_metadata`.
    async fn stamp_origin_identity(
        &self,
        agent: &Arc<AgentInstance>,
        session_id: &SessionId,
        metadata: &mut HashMap<String, String>,
    ) {
        let Some((channel, conversation)) = agent.origin_route(session_id).await else {
            metadata.insert(UNATTENDED_KEY.to_string(), "true".to_string());
            return;
        };
        // A boot resume is a system-initiated continuation: guest role floor +
        // the origin channel's tool_permissions deny layer, derived from the
        // process-global channel-config snapshot (published at the end of
        // `initialize_inbound_router`). Shared verbatim with the goal wake path
        // so both fail closed identically. Merges over `metadata` (its keys are
        // exactly the identity keys, overwriting any pre-stamped value).
        metadata.extend(
            crate::gateway::channel_policy::system_continuation_identity(&channel, &conversation),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::events::{ToolOutput, TurnId};

    /// See `session::service::tests::the_accessor_exposes_this_handle_to_the_roster`
    /// for why this asserts through the accessor rather than the static.
    #[test]
    fn the_accessor_exposes_this_handle_to_the_roster() {
        let slot = global_resume_coordinator_slot();
        assert_eq!(slot.id(), "gateway/resume-coordinator");
        assert!(matches!(slot.missing(), MissingSemantics::FailsClosed));
    }

    /// Every counter the report carries is SUMMED by `absorb`, and `refused`
    /// is appended — a counter it forgot would undercount the boot line for
    /// every fanned-out scan and nothing else would notice (criterion #6).
    ///
    /// Every field is 1 so a forgotten one reads 0, not a default that
    /// happens to match; the second absorb tells a sum from an overwrite.
    #[test]
    fn absorb_sums_every_counter_and_appends_every_refusal() {
        let one = ResumeReport {
            scanned: 1,
            resumed: 1,
            abandoned: 1,
            skipped: 1,
            delegated: 1,
            busy: 1,
            refused: vec![(SessionId::main("absorbed"), ResumeRefusal::AgentMissing)],
            skipped_unknown_age: 1,
            contradictions: 1,
            degraded: 1,
            unsnapshotted: 1,
            notified: 1,
            replayed: 1,
            effects_confirmed: 1,
        };
        let mut total = ResumeReport::default();
        total.absorb(one.clone());
        assert_eq!(total, one, "absorbing into an empty report yields the part");
        total.absorb(one.clone());
        // Exhaustive destructure (no `..`): a new counter must be asserted here.
        let ResumeReport {
            scanned,
            resumed,
            abandoned,
            skipped,
            delegated,
            busy,
            refused,
            skipped_unknown_age,
            contradictions,
            degraded,
            unsnapshotted,
            notified,
            replayed,
            effects_confirmed,
        } = total;
        assert_eq!(
            [
                scanned,
                resumed,
                abandoned,
                skipped,
                delegated,
                busy,
                skipped_unknown_age,
                contradictions,
                degraded,
                unsnapshotted,
                notified,
                replayed,
                effects_confirmed,
            ],
            [2; 13],
            "every counter is a sum, not the last part's value"
        );
        assert_eq!(refused, [one.refused[0].clone(), one.refused[0].clone()]);
    }

    /// The notice quotes the head of the prompt by `char`, so a multibyte
    /// prompt longer than the head is cut between code points, not inside
    /// one — and it dates the loss from the row, not from now.
    #[test]
    fn the_lost_input_notice_quotes_a_char_bounded_head_and_the_rows_time() {
        let prompt: String = "买".repeat(100);
        let note = lost_input_notice(1_700_000_000, &prompt);
        let quoted = note
            .split('«')
            .nth(1)
            .and_then(|s| s.split('»').next())
            .expect("the quoted head");
        assert_eq!(quoted.chars().count(), 80);
        assert!(quoted.chars().all(|c| c == '买'), "{quoted}");
        assert!(note.contains("2023-11-14T22:13:20+00:00"), "{note}");
        assert!(note.contains("lost before it was recorded") && note.contains("re-send"));
    }

    fn rec(seq: u64, event: SessionEvent, created_at_ms: i64) -> SessionEventRecord {
        SessionEventRecord {
            seq,
            event,
            created_at_ms,
        }
    }

    fn run_started(at: i64) -> SessionEvent {
        SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: format!("r-{at}"),
            at,
            project_root: None,
            envelope: None,
            telecom_provenance:
                crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        }
    }

    fn run_finished(at: i64) -> SessionEvent {
        SessionEvent::RunFinished {
            run_id: format!("r-{at}"),
            outcome: RunOutcome::Completed,
            at,
        }
    }

    #[test]
    fn feedback_recovery_scopes_the_guard_to_the_anchored_user_row() {
        let user = |wire| SessionEvent::UserMessage {
            turn_id: TurnId::new_v4(),
            content: serde_json::from_value(wire).unwrap(),
            at: 1,
            synthetic: false,
            author_user_id: None,
        };
        let legacy = || user(serde_json::json!({"text":"legacy"}));
        // Even an unreadable locator must fail closed. A later user row does
        // not change the input of an already-started run.
        let selected =
            || user(serde_json::json!({"text":"check", "blocks":[{"type":"workspace_feedback"}]}));
        let events = [
            rec(1, selected(), 1),
            rec(2, run_started(2), 2),
            rec(3, tool_requested("call"), 3),
            rec(4, legacy(), 4),
            rec(5, run_finished(2), 5),
            rec(6, run_started(6), 6),
            rec(7, selected(), 7),
            rec(8, legacy(), 8),
            rec(9, run_started(9), 9),
        ];
        for anchor in [1, 2, 7] {
            assert!(selection_refusal(&events, anchor).is_some());
        }
        for anchor in [4, 6, 8, 9] {
            assert!(selection_refusal(&events, anchor).is_none());
        }
    }

    fn tool_requested(call_id: &str) -> SessionEvent {
        SessionEvent::ToolCallRequested {
            identity: None,
            turn_id: TurnId::new_v4(),
            call_id: call_id.to_string(),
            name: "bash_exec".to_string(),
            input: serde_json::json!({}),
            at: 1,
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
            at: 2,
        }
    }

    #[test]
    fn classify_clean_when_last_marker_is_finished() {
        let markers = vec![rec(1, run_started(10), 10), rec(2, run_finished(20), 20)];
        assert_eq!(reduce_disposition(&markers), Ok(RunDisposition::Clean));
    }

    #[test]
    fn classify_interrupted_single_dangling_start() {
        let markers = vec![
            rec(1, run_started(10), 10),
            rec(2, run_finished(20), 20),
            rec(3, run_started(30), 30),
        ];
        assert_eq!(
            reduce_disposition(&markers),
            Ok(RunDisposition::Interrupted { attempts: 0 })
        );
    }

    /// §5.1: the cap counts the coordinator's own `ResumeAttempted` stamps
    /// since the last finish — what was TRIED — not the `RunStarted` markers
    /// those tries happened to leave behind. A stamp with no `RunStarted`
    /// after it is a resume that died before its run opened, and it counts.
    #[test]
    fn classify_counts_stamps_since_last_finish() {
        let stamp = |target: u64, attempt: u32| SessionEvent::ResumeAttempted { target, attempt };
        // Three boots that each stamped intent and crashed before RunStarted.
        let markers = vec![
            rec(1, run_finished(10), 10),
            rec(2, run_started(20), 20),
            rec(3, stamp(2, 1), 30),
            rec(4, stamp(2, 2), 40),
            rec(5, stamp(2, 3), 50),
        ];
        assert_eq!(
            reduce_disposition(&markers),
            Ok(RunDisposition::Interrupted { attempts: 3 })
        );
        // Three bare RunStarted: three crashes, zero resumes tried.
        let markers = vec![
            rec(1, run_finished(10), 10),
            rec(2, run_started(20), 20),
            rec(3, run_started(30), 30),
            rec(4, run_started(40), 40),
        ];
        assert_eq!(
            reduce_disposition(&markers),
            Ok(RunDisposition::Interrupted { attempts: 0 })
        );
        // A finish resets the ratchet.
        let markers = vec![
            rec(1, run_started(10), 10),
            rec(2, stamp(1, 1), 20),
            rec(3, run_finished(30), 30),
            rec(4, run_started(40), 40),
        ];
        assert_eq!(
            reduce_disposition(&markers),
            Ok(RunDisposition::Interrupted { attempts: 0 })
        );
    }

    #[test]
    fn classify_interrupted_when_no_finish_at_all() {
        let markers = vec![rec(1, run_started(10), 10)];
        assert_eq!(
            reduce_disposition(&markers),
            Ok(RunDisposition::Interrupted { attempts: 0 })
        );
    }

    /// ③-D8's falsification arm. A run whose `RunStarted` is ancient but whose
    /// last tool call landed a moment ago is alive, and measuring its age from
    /// the marker abandons exactly the long runs resume exists for.
    ///
    /// Goes red if `last_alive_at` is reverted to reading the marker alone.
    #[test]
    fn recency_is_measured_from_the_last_activity_not_the_marker() {
        let events = vec![
            rec(1, run_started(10), 1_000),
            rec(2, tool_requested("c1"), 900_000),
        ];
        let reduction = reduce_run(&events).expect("legal log");
        assert_eq!(
            last_alive_at(&reduction, &events[0]),
            900_000,
            "the dispatch is newer than the marker that opened the run"
        );
    }

    /// The other direction: a run that opened and recorded nothing has no
    /// in-scope activity, so the marker's own recording time is the newest
    /// fact there is. `None` here may not read as "epoch" — that would abandon
    /// every freshly-opened run.
    #[test]
    fn a_run_that_recorded_nothing_is_dated_by_its_marker() {
        let events = vec![rec(1, run_started(10), 5_000)];
        let reduction = reduce_run(&events).expect("legal log");
        assert_eq!(reduction.progress.last_activity_at, None);
        assert_eq!(last_alive_at(&reduction, &events[0]), 5_000);
    }

    /// An answered call is still activity — the run was alive when its result
    /// landed, whether or not anything is left dangling.
    #[test]
    fn an_answered_call_is_still_activity() {
        let events = vec![
            rec(1, run_started(10), 1_000),
            rec(2, tool_requested("c1"), 2_000),
            rec(3, tool_result("c1"), 3_000),
        ];
        let reduction = reduce_run(&events).expect("legal log");
        assert!(reduction.dangling.is_empty());
        assert_eq!(last_alive_at(&reduction, &events[0]), 3_000);
    }

    /// The coordinator's own stamp is not activity: a run interrupted long ago
    /// and stamped a moment ago is still dated by its last real event. Read
    /// against the `RunStarted` record (what `handle_interrupted` passes), not
    /// against "the last marker" — since §5.1 the last marker is usually the
    /// newest stamp, which is exactly the record that must not count.
    #[test]
    fn recency_is_not_refreshed_by_an_intent_stamp() {
        let events = vec![
            rec(1, run_started(10), 1_000),
            rec(2, tool_requested("c1"), 2_000),
            rec(
                3,
                SessionEvent::ResumeAttempted {
                    target: 1,
                    attempt: 1,
                },
                900_000,
            ),
        ];
        let reduction = reduce_run(&events).expect("legal log");
        assert_eq!(last_alive_at(&reduction, &events[0]), 2_000);

        let only_stamped = vec![
            rec(1, run_started(10), 1_000),
            rec(
                2,
                SessionEvent::ResumeAttempted {
                    target: 1,
                    attempt: 1,
                },
                900_000,
            ),
        ];
        let reduction = reduce_run(&only_stamped).expect("legal log");
        assert_eq!(
            last_alive_at(&reduction, &only_stamped[0]),
            1_000,
            "nothing happened inside the run; the marker that opened it dates it"
        );
    }

    /// Every refusal carries a word of its own. A new variant that fans into
    /// an existing word would make two different answers read alike in the
    /// receipt, the CLI and the doctor at once.
    #[test]
    fn every_refusal_has_its_own_reason_word() {
        let all = [
            ResumeRefusal::LogInconsistent(LogContradiction::OutOfOrderSlice { at_seq: 7 }),
            ResumeRefusal::AgentMissing,
            ResumeRefusal::BoundaryRepairFailed("append failed".into()),
            ResumeRefusal::RetriggerFailed("adapter said no".into()),
            ResumeRefusal::IntentStampFailed("stamp append failed".into()),
            ResumeRefusal::TailReadFailed("range read failed".into()),
            ResumeRefusal::AuthorityRefused("principal deactivated".into()),
            ResumeRefusal::AuthorityUnknown("users store read failed".into()),
            ResumeRefusal::TelecomProvenanceUnreadable("marker corrupt".into()),
            ResumeRefusal::TelecomProvenanceLegacy("pre-marker record".into()),
            ResumeRefusal::WorkspaceFeedbackRequiresResubmission,
        ];
        let words: std::collections::HashSet<&str> = all.iter().map(|r| r.reason()).collect();
        assert_eq!(words.len(), all.len(), "two refusals share one word");
        for refusal in &all {
            assert!(
                !refusal.detail().is_empty(),
                "{refusal:?} reports no detail an operator could act on"
            );
        }
        assert!(
            all[0].detail().contains("seq 7"),
            "a log contradiction must name where: {}",
            all[0].detail()
        );
    }

    // ---- ④ the crash-time envelope --------------------------------------

    fn facts(
        project_root: Option<&str>,
        envelope: Option<crate::session::events::RunEnvelopeSnapshot>,
    ) -> crate::session::reduction::RunStartFacts {
        facts_with_marker(
            project_root,
            envelope,
            crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        )
    }

    fn facts_with_marker(
        project_root: Option<&str>,
        envelope: Option<crate::session::events::RunEnvelopeSnapshot>,
        telecom_provenance: crate::gateway::telecom::persisted_marker::PersistedTelecomMarker,
    ) -> crate::session::reduction::RunStartFacts {
        crate::session::reduction::RunStartFacts {
            workspace_evidence: None,
            seq: 1,
            run_id: "r".to_string(),
            project_root: project_root.map(str::to_string),
            envelope,
            telecom_provenance,
        }
    }

    fn envelope_with(
        model: Option<&str>,
        provider: Option<&str>,
        exec_tier: Option<&str>,
    ) -> crate::session::events::RunEnvelopeSnapshot {
        crate::session::events::RunEnvelopeSnapshot {
            local_only: false,
            exec_tier: exec_tier.map(str::to_string),
            session_mode: Some("code".to_string()),
            mode_route_reason: None,
            handoff: None,
            human_turn_id: None,
            memory_partition: None,
            think_level: Some("high".to_string()),
            memory_mode: Some("off".to_string()),
            model: model.map(str::to_string),
            model_provider: provider.map(str::to_string),
            allowed_tools: None,
            btw: None,
        }
    }

    fn pinnable(names: &[&str]) -> std::collections::BTreeSet<String> {
        names.iter().map(|n| (*n).to_string()).collect()
    }

    #[test]
    fn a_missing_model_has_no_dispatchable_pin() {
        let plan = plan_resume(
            Some(&facts(None, Some(envelope_with(None, None, Some("full"))))),
            None,
            &|_| true,
        );
        assert!(!plan.unsnapshotted);
        assert!(plan.model_override.is_none());
    }

    #[test]
    fn a_snapshot_scope_reaches_the_request_and_an_absent_one_stamps_nothing() {
        use crate::gateway::execution_engine::slash_skill_scope::from_metadata;
        let mut env = envelope_with(Some("gpt-5.6"), Some("openai"), Some("full"));
        env.allowed_tools = Some(vec!["file_read".to_string()]);
        let plan = plan_resume(
            Some(&facts(None, Some(env))),
            Some(&pinnable(&["openai"])),
            &|_| true,
        );
        assert_eq!(
            from_metadata(&plan.knobs),
            Some(["file_read".to_string()].into_iter().collect())
        );
        assert!(!plan.degraded && !plan.unsnapshotted);

        let plan = plan_resume(
            Some(&facts(
                None,
                Some(envelope_with(Some("gpt-5.6"), Some("openai"), Some("full"))),
            )),
            Some(&pinnable(&["openai"])),
            &|_| true,
        );
        assert_eq!(
            from_metadata(&plan.knobs),
            None,
            "no declaration ⇒ full surface"
        );
        assert!(!plan.degraded, "an optional fact never degrades a resume");
    }

    /// The `/btw` stamp is replayed verbatim so the resumed side question
    /// keeps its read-only ceiling — except the promote sentinel: a promote
    /// is not a run. A replayed sentinel would not reach the promote arm
    /// (the resume is addressed to the side session, and that arm only
    /// serves a redirect from a main key); it would run a pointless
    /// side-session turn, so it is refused instead.
    #[test]
    fn a_btw_question_is_replayed_but_a_promote_sentinel_is_not() {
        use crate::gateway::btw::{BTW_METADATA_KEY, PROMOTE_STAMP};
        let mut env = envelope_with(Some("m"), Some("openai"), Some("ask"));
        env.btw = Some("is it green?".into());
        let plan = plan_resume(
            Some(&facts(None, Some(env.clone()))),
            Some(&pinnable(&["openai"])),
            &|_| true,
        );
        assert_eq!(
            plan.knobs.get(BTW_METADATA_KEY).map(String::as_str),
            Some("is it green?")
        );

        env.btw = Some(PROMOTE_STAMP.into());
        let plan = plan_resume(
            Some(&facts(None, Some(env))),
            Some(&pinnable(&["openai"])),
            &|_| true,
        );
        assert_eq!(
            plan.knobs.get(BTW_METADATA_KEY),
            None,
            "a promote is not a run; replayed on the side session it would be a \
             pointless read-only turn, never the promote arm"
        );
    }

    /// The mirror of `busy_queue/durable.rs`'s rule: a re-triggered run that
    /// carries the side-question stamp rides the bus alone. With a channel
    /// registry AND a bound origin route in hand, the stamped run's final
    /// reply must still reach no channel — a re-delivered side answer must
    /// not land on the origin conversation unmarked — and the route lookup
    /// is never even polled for it; the unstamped twin, same registry, same
    /// route, fans out.
    #[tokio::test]
    async fn a_stamped_resume_skips_the_origin_fan_out_and_an_unstamped_one_takes_it() {
        use crate::gateway::channel::{
            Channel, ChannelCapabilities, ChannelId, ChannelInfo, ChannelResult, ChannelState,
            ChannelStatus, MessageId, OutboundMessage, SendOperation, SendResult,
        };
        use crate::gateway::channel_registry::ChannelRegistry;
        use crate::gateway::event_emitter::{CollectingEventEmitter, RunSummary, StreamEvent};

        struct Seen {
            info: ChannelInfo,
            state: ChannelState,
            seen: Arc<tokio::sync::Mutex<Vec<String>>>,
        }

        #[async_trait::async_trait]
        impl Channel for Seen {
            fn info(&self) -> &ChannelInfo {
                &self.info
            }
            fn state(&self) -> &ChannelState {
                &self.state
            }
            async fn start(&mut self) -> ChannelResult<()> {
                Ok(())
            }
            async fn stop(&mut self) -> ChannelResult<()> {
                Ok(())
            }
            fn send(&self, message: OutboundMessage) -> SendOperation {
                let seen = Arc::clone(&self.seen);
                Box::pin(async move {
                    seen.lock().await.push(message.text.clone());
                    Ok(SendResult {
                        message_id: MessageId::new("ok"),
                        timestamp: chrono::Utc::now(),
                    })
                })
            }
        }

        let seen = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let registry = Arc::new(ChannelRegistry::new());
        registry
            .register(Box::new(Seen {
                info: ChannelInfo {
                    id: ChannelId::new("origin"),
                    name: "origin".to_string(),
                    channel_type: "test".to_string(),
                    status: ChannelStatus::Connected,
                    capabilities: ChannelCapabilities::default(),
                },
                state: ChannelState::new(8),
                seen: seen.clone(),
            }))
            .await;
        // The route lookup, instrumented: `looked_up` flips only if the
        // future is polled, which is the cost a stamped resume must not pay.
        let looked_up = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let route = |flag: Arc<std::sync::atomic::AtomicBool>| async move {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            Some(("origin".to_string(), "conv-1".to_string()))
        };

        let reply = |text: &str| StreamEvent::RunComplete {
            run_id: "r".to_string(),
            seq: 0,
            summary: RunSummary {
                final_response: Some(text.to_string()),
                ..Default::default()
            },
            total_duration_ms: 0,
        };

        let bus = Arc::new(CollectingEventEmitter::new());
        retrigger_emitter(
            bus.clone(),
            Some(registry.clone()),
            route(looked_up.clone()),
            true,
        )
        .await
        .emit(reply("side answer"))
        .await
        .unwrap();
        assert_eq!(
            bus.events().await.len(),
            1,
            "the bus still carries the stamped run's frames"
        );
        assert!(
            seen.lock().await.is_empty(),
            "a stamped resume must not fan its answer out to the origin channel"
        );
        assert!(
            !looked_up.load(std::sync::atomic::Ordering::SeqCst),
            "a stamped resume must not pay for the origin-route lookup"
        );

        let ordinary =
            retrigger_emitter(bus, Some(registry), route(looked_up.clone()), false).await;
        ordinary
            .emit(StreamEvent::RunAccepted {
                run_id: "r".into(),
                session_key: "agent:ordinary:main".into(),
                accepted_at: String::new(),
            })
            .await
            .unwrap();
        ordinary.emit(reply("ordinary answer")).await.unwrap();
        assert!(
            looked_up.load(std::sync::atomic::Ordering::SeqCst),
            "the unstamped twin looks the route up"
        );
        assert_eq!(
            seen.lock().await.as_slice(),
            ["ordinary answer".to_string()],
            "the unstamped twin, same registry and route, fans out"
        );
    }

    #[test]
    fn a_recorded_model_resumes_without_degradation() {
        let plan = plan_resume(
            Some(&facts(
                None,
                Some(envelope_with(Some("gpt-5.6"), Some("openai"), None)),
            )),
            Some(&pinnable(&["openai"])),
            &|_| true,
        );
        assert!(
            !plan.degraded,
            "a model that is still valid gives nothing up"
        );
        assert!(plan.degrade.is_none());
        assert_eq!(
            plan.model_override
                .as_ref()
                .map(crate::gateway::model_override::ModelOverride::model),
            Some("gpt-5.6")
        );
    }

    /// The three replayable knobs ride on their own metadata keys, and the
    /// tier rides on the CEILING key — never on `exec_tier`, which is the
    /// request rung and would let a resume raise a tightened conversation.
    #[test]
    fn the_snapshot_knobs_reach_the_request_and_the_tier_rides_the_ceiling_key() {
        let plan = plan_resume(
            Some(&facts(
                None,
                Some(envelope_with(Some("gpt-5.6"), Some("openai"), Some("full"))),
            )),
            Some(&pinnable(&["openai"])),
            &|_| true,
        );
        assert_eq!(
            plan.knobs
                .get(crate::gateway::execution_engine::RESUME_TIER_CEILING_KEY)
                .map(String::as_str),
            Some("full")
        );
        assert_eq!(
            plan.knobs
                .get(crate::config::types::policies::EXEC_TIER_SESSION_KEY),
            None,
            "the tier must never arrive as the request rung"
        );
        assert_eq!(
            plan.knobs
                .get(crate::config::types::policies::MODE_SESSION_KEY)
                .map(String::as_str),
            Some("code")
        );
        assert_eq!(
            plan.knobs
                .get(crate::agents::thinking::THINK_LEVEL_SESSION_KEY)
                .map(String::as_str),
            Some("high")
        );
        assert_eq!(
            plan.knobs
                .get(crate::memory::session_memory_mode::MEMORY_MODE_SESSION_KEY)
                .map(String::as_str),
            Some("off")
        );
        assert!(!plan.degraded);
        assert!(!plan.unsnapshotted);
        assert!(plan.degrade.is_none());
    }

    /// A live pin is replayed verbatim, as a qualified override.
    #[test]
    fn a_live_snapshot_model_is_replayed_as_a_qualified_override() {
        let plan = plan_resume(
            Some(&facts(
                None,
                Some(envelope_with(Some("gpt-5.6"), Some("openai"), None)),
            )),
            Some(&pinnable(&["openai"])),
            &|_| true,
        );
        assert_eq!(
            plan.model_override,
            Some(crate::gateway::model_override::ModelOverride::Qualified {
                provider: "openai".to_string(),
                model: "gpt-5.6".to_string(),
            })
        );
        assert!(!plan.degraded);
    }

    #[test]
    fn a_retired_snapshot_model_cannot_resume_on_its_successor() {
        let plan = plan_resume(
            Some(&facts(
                None,
                Some(envelope_with(Some("deepseek-chat"), Some("deepseek"), None)),
            )),
            Some(&pinnable(&["deepseek"])),
            &|_| true,
        );
        assert!(plan.model_override.is_none());
    }

    #[test]
    fn a_pin_on_an_unconfigured_provider_is_dropped_not_replayed() {
        let plan = plan_resume(
            Some(&facts(
                None,
                Some(envelope_with(Some("m-x"), Some("gone-inc"), None)),
            )),
            Some(&pinnable(&["openai"])),
            &|_| true,
        );
        assert_eq!(plan.model_override, None);
        assert!(plan.degrade.is_none());
    }

    /// "No published pinnable set" is *unvalidated*, never "nothing is
    /// pinnable" — the same reading `select_model` takes of the same handle.
    #[test]
    fn an_unpublished_pinnable_set_does_not_drop_the_pin() {
        let plan = plan_resume(
            Some(&facts(
                None,
                Some(envelope_with(Some("m-x"), Some("whatever"), None)),
            )),
            None,
            &|_| true,
        );
        assert!(plan.model_override.is_some());
        assert!(!plan.degraded);
    }

    #[test]
    fn directory_handoff_cannot_resume_the_old_phase_after_a_switch_request() {
        let request = |action| {
            rec(
                2,
                SessionEvent::tool_call_requested(
                    TurnId::new_v4(),
                    "switch-id".into(),
                    "project_manage".into(),
                    serde_json::json!({"action": action, "path": "/project B"}),
                    None,
                ),
                2,
            )
        };
        assert!(verify_directory_handoff(&[request("list")], 1).is_ok());
        let log = [request("switch_directory")];
        // Covers both sides of the commit until a new opener proves the B phase.
        assert!(verify_directory_handoff(&log, 1).is_err());
        assert!(verify_directory_handoff(&log, 4).is_ok());
    }

    #[test]
    fn directory_admission_unanswered_never_borrows_a_later_selection() {
        use crate::gateway::session_store::types::SessionMetadata;
        let plan = ResumePlan {
            telecom_restore: Some(
                crate::gateway::telecom::persisted_marker::MarkerRestore::Ordinary,
            ),
            ..ResumePlan::default()
        };
        let mut row = SessionMetadata::default();
        let resume = |row: &SessionMetadata| {
            admit_resume(
                |_| crate::scope::authority::FireAuthority::Legacy,
                || false,
                Some(row),
                HashMap::new(),
                &crate::routing::session_key::SessionKey::main("main"),
                None,
                None,
                &plan,
            )
        };
        assert!(resume(&row).is_ok());
        row.identity_meta
            .get_or_insert_with(Default::default)
            .custom
            .insert(
                "session_directory".into(),
                serde_json::json!({"revision": 2, "selection": null}),
            );
        assert!(matches!(
            resume(&row),
            Err(ResumeRefusal::WorkspaceUnverified(_))
        ));
    }

    #[test]
    fn directory_admission_resume_refuses_changed_projects_and_downgraded_actors() {
        use crate::gateway::security::store::{SecurityStore, UserRole};
        use crate::gateway::session_store::types::SessionMetadata;
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path().canonicalize().unwrap();
        crate::projects::mark_git_root(&root);
        let cwd = root.join("sub");
        std::fs::create_dir(&cwd).unwrap();
        let mut start = facts(None, None);
        start.workspace_evidence = Some(
            serde_json::from_value(serde_json::json!({
                "kind": "session_directory", "cwd": cwd, "project_root": root, "revision": 3,
            }))
            .unwrap(),
        );
        let plan = plan_resume(Some(&start), None, &|path| path.is_dir());
        let resume = |role| {
            let users = SecurityStore::in_memory().unwrap();
            users.create_user("u-alice", "Alice", role).unwrap();
            let row = SessionMetadata {
                owner_user_id: Some("u-alice".into()),
                scope_id: Some("personal:u-alice".into()),
                ..Default::default()
            };
            admit_resume(
                |s| crate::scope::authority::resolve_with(Some(&users), &s),
                || true,
                Some(&row),
                plan.knobs.clone(),
                &crate::routing::session_key::SessionKey::main("main"),
                plan.workspace.clone(),
                None,
                &plan,
            )
        };
        assert_eq!(
            resume(UserRole::Admin).unwrap().workspace_path(),
            Some(cwd.as_path())
        );
        assert!(matches!(
            resume(UserRole::Member),
            Err(ResumeRefusal::WorkspaceUnverified(_))
        ));
        crate::projects::mark_git_root(&cwd);
        assert!(matches!(
            resume(UserRole::Admin),
            Err(ResumeRefusal::WorkspaceUnverified(_))
        ));
        std::fs::rename(&cwd, root.join("moved")).unwrap();
        assert!(matches!(
            resume(UserRole::Admin),
            Err(ResumeRefusal::WorkspaceUnverified(_))
        ));
    }

    #[test]
    fn directory_admission_resume_preserves_reset_revision() {
        let mut start = facts(None, None);
        start.workspace_evidence = Some(
            serde_json::from_value(serde_json::json!({
                "kind": "session_default", "path": null, "revision": 18,
            }))
            .unwrap(),
        );
        let plan = plan_resume(Some(&start), None, &|_| false);
        assert_eq!(plan.workspace, None);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&plan.knobs["session_directory"]).unwrap(),
            serde_json::json!({"revision":18,"selection":null})
        );
    }

    #[test]
    fn directory_admission_resume_keeps_pinned_cwd_and_revision_without_envelope() {
        let mut start = facts(Some("/repo/sub"), None);
        start.workspace_evidence = Some(serde_json::from_value(serde_json::json!({
            "kind": "session_directory", "cwd": "/repo/sub", "project_root": "/repo", "revision": 17,
        })).unwrap());
        let plan = plan_resume(Some(&start), None, &|_| true);
        assert_eq!(
            plan.workspace.as_deref(),
            Some(std::path::Path::new("/repo/sub"))
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&plan.knobs["session_directory"]).unwrap(),
            serde_json::json!({"revision":17,"selection":{"cwd":"/repo/sub","project_root":"/repo"}})
        );
        let gone = plan_resume(Some(&start), None, &|_| false);
        assert!(
            !gone.degraded,
            "selected directories must never degrade to default"
        );
        assert_eq!(gone.workspace, plan.workspace);
    }

    /// A project folder that has since gone away degrades to the agent
    /// workspace *and* says so (ruling A9) — a silent fallback would write
    /// the recovered run's files where nobody is looking.
    #[test]
    fn a_vanished_project_root_degrades_and_is_stated() {
        let plan = plan_resume(
            Some(&facts(Some("/gone"), Some(envelope_with(None, None, None)))),
            None,
            &|_| false,
        );
        assert_eq!(plan.workspace, None);
        assert!(plan.degraded);
        assert!(plan.degrade.expect("stated").sentence.contains("/gone"));
    }

    /// An explicit ordinary marker survives even when the optional envelope
    /// is absent, so admission can distinguish it from a legacy marker.
    #[test]
    fn a_no_envelope_preserves_ordinary_telecom_provenance() {
        let plan = plan_resume(
            Some(&facts_with_marker(
                Some("/p"),
                None,
                crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
            )),
            None,
            &|_| true,
        );
        assert!(plan.unsnapshotted);
        assert_eq!(
            plan.telecom_restore,
            Some(crate::gateway::telecom::persisted_marker::MarkerRestore::Ordinary)
        );
    }

    #[test]
    fn a_no_envelope_restores_public_telecom_provenance_exactly() {
        let ctx = crate::gateway::telecom::TelecomPublicContext::from_admitted_sms(
            &crate::gateway::telecom::SmsInboundMeta {
                region: "region".into(),
                binding_ref: "binding".into(),
                provider_account_id: "account".into(),
                provider_message_id: "message".into(),
                envelope_event_id: "event".into(),
                connection_generation: 7,
                service_address: "+15550001111".into(),
                peer_address: "+15552223333".into(),
                encoding: aleph_protocol::telecom_relay::SmsEncoding::Gsm7,
                segment_count: 1,
                created_at: chrono::Utc::now(),
                expires_at: chrono::Utc::now(),
            },
        );
        let marker =
            crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::capture(Some(&ctx));
        let plan = plan_resume(Some(&facts_with_marker(None, None, marker)), None, &|_| {
            true
        });
        assert!(plan.unsnapshotted);
        assert_eq!(
            plan.telecom_restore,
            Some(crate::gateway::telecom::persisted_marker::MarkerRestore::Public(ctx))
        );
    }

    /// A marker written before the envelope existed is counted, not assumed
    /// away: the first boot after this ships is what reports the real size of
    /// the pre-envelope backlog.
    #[test]
    fn a_legacy_marker_is_unsnapshotted_and_replays_nothing() {
        let plan = plan_resume(Some(&facts(Some("/p"), None)), None, &|_| true);
        assert!(plan.unsnapshotted);
        assert!(plan.knobs.is_empty());
        assert_eq!(plan.model_override, None);
        assert_eq!(plan.workspace, Some(std::path::PathBuf::from("/p")));
    }

    /// No `open_run` at all — the ③-D2 shape where the `RunStarted` append
    /// failed and the run executed anyway. Nothing to replay; today's values
    /// apply, and the count says so.
    #[test]
    fn a_missing_open_run_is_unsnapshotted_rather_than_invented() {
        let plan = plan_resume(None, None, &|_| true);
        assert!(plan.unsnapshotted);
        assert!(plan.knobs.is_empty());
        assert_eq!(plan.workspace, None);
        assert!(plan.degrade.is_none());
    }

    #[test]
    fn a_legacy_workspace_degradation_never_licenses_a_substitute_model() {
        let plan = plan_resume(
            Some(&facts(
                Some("/gone"),
                Some(envelope_with(Some("m-x"), Some("gone-inc"), None)),
            )),
            Some(&pinnable(&["openai"])),
            &|_| false,
        );
        let s = plan.degrade.expect("stated").sentence;
        assert!(s.contains("/gone"), "{s}");
        assert!(plan.model_override.is_none());
        assert!(!s.contains("m-x"), "{s}");
    }

    /// I2: a resumed run must carry the session's SCOPE, not just its folder.
    /// Without the stamp the run is unscoped and its memory writes land in the
    /// base partition — org-tier, readable by everyone — which for a project
    /// room means the room's memory leaks out of the room.
    #[test]
    fn a_resumed_room_run_carries_the_rooms_scope() {
        use crate::gateway::session_store::types::SessionMetadata;

        let room = SessionMetadata {
            owner_user_id: Some("u-alice".to_string()),
            scope_id: Some(crate::scope::ScopeId::Project("p-standup".into()).render()),
            ..Default::default()
        };
        let meta = resume_metadata(Some(std::path::Path::new("/srv/room")), Some(&room));

        assert_eq!(meta.get("resume").map(String::as_str), Some("true"));
        assert!(meta.contains_key("project_root"), "the folder still rides");
        // Assert through the consumer, not the raw keys: `with_request_scope`
        // reaches the run through exactly this call.
        let scope = crate::scope::scope_from_metadata(&meta)
            .expect("a project-scoped session must resolve a scope");
        assert_eq!(
            scope.scope,
            crate::scope::ScopeId::Project("p-standup".into())
        );
        assert_eq!(scope.owner_user_id, "u-alice");
    }

    /// N8: a member's session resumed at boot (no caller role in scope) used
    /// to run as operator. The resolved authority stamps `member`.
    #[test]
    fn a_boot_resumed_member_session_runs_as_member() {
        use crate::gateway::security::store::{SecurityStore, UserRole};
        use crate::gateway::session_store::types::SessionMetadata;
        let users = SecurityStore::in_memory().unwrap();
        users.create_user("u-bob", "Bob", UserRole::Member).unwrap();
        let row = SessionMetadata {
            owner_user_id: Some("u-bob".into()),
            scope_id: Some("personal:u-bob".into()),
            ..Default::default()
        };
        let mut meta = resume_metadata(None, Some(&row));
        let authority = crate::scope::authority::resolve_with(
            Some(&users),
            &crate::gateway::fire_gate::subject_for_session_row(Some(&row), &meta),
        );
        resume_authority(crate::gateway::fire_gate::apply(authority, &mut meta))
            .expect("an active member resumes");
        assert_eq!(meta.get("caller_role").map(String::as_str), Some("member"));
    }

    /// Ruling (b) at the resume site: the request `admit_resume` hands back —
    /// the one `retrigger` executes — carries the grant resolved for this row.
    /// A member's PERSONAL session, so the member ceiling (not the room floor)
    /// supplies `caller_role`.
    #[test]
    fn the_resumed_request_carries_the_resolved_grant() {
        use crate::gateway::security::store::{SecurityStore, UserRole};
        use crate::gateway::session_store::types::SessionMetadata;
        let users = SecurityStore::in_memory().unwrap();
        users.create_user("u-bob", "Bob", UserRole::Member).unwrap();
        let row = SessionMetadata {
            owner_user_id: Some("u-bob".into()),
            scope_id: Some("personal:u-bob".into()),
            ..Default::default()
        };
        let session_id = crate::routing::session_key::SessionKey::Main {
            agent_id: "main".to_string(),
            main_key: crate::routing::session_key::DEFAULT_MAIN_KEY.to_string(),
            epoch: 0,
        };
        let request = admit_resume(
            |s| crate::scope::authority::resolve_with(Some(&users), &s),
            || true,
            Some(&row),
            resume_metadata(None, Some(&row)),
            &session_id,
            None,
            None,
            &ResumePlan {
                telecom_restore: Some(
                    crate::gateway::telecom::persisted_marker::MarkerRestore::Ordinary,
                ),
                ..ResumePlan::default()
            },
        )
        .expect("an active member resumes");
        assert_eq!(
            request.metadata.get("caller_role").map(String::as_str),
            Some("member")
        );
        assert_eq!(
            request.metadata.get("resume").map(String::as_str),
            Some("true")
        );
    }

    fn public_ctx() -> crate::gateway::telecom::TelecomPublicContext {
        crate::gateway::telecom::TelecomPublicContext::from_admitted_sms(
            &crate::gateway::telecom::SmsInboundMeta {
                region: "region-secret".into(),
                binding_ref: "binding-secret".into(),
                provider_account_id: "account".into(),
                provider_message_id: "message".into(),
                envelope_event_id: "event".into(),
                connection_generation: 7,
                service_address: "+15550001111".into(),
                peer_address: "+15552223333".into(),
                encoding: aleph_protocol::telecom_relay::SmsEncoding::Gsm7,
                segment_count: 1,
                created_at: chrono::Utc::now(),
                expires_at: chrono::Utc::now(),
            },
        )
    }

    fn marker_from_json(
        v: serde_json::Value,
    ) -> crate::gateway::telecom::persisted_marker::PersistedTelecomMarker {
        serde_json::from_value(v).unwrap()
    }

    /// The pure provenance gate: only explicit Ordinary / Public pass; absent,
    /// Legacy, Unknown and Corrupt are refused, and the refusal text never
    /// carries marker contents.
    #[test]
    fn gate_provenance_admits_only_ordinary_and_public() {
        use crate::gateway::telecom::persisted_marker::{MarkerRestore, PersistedTelecomMarker};
        assert_eq!(
            gate_provenance(Some(&MarkerRestore::Ordinary)).unwrap(),
            None
        );
        let ctx = public_ctx();
        assert_eq!(
            gate_provenance(Some(&MarkerRestore::Public(ctx.clone()))).unwrap(),
            Some(ctx)
        );
        let secret = serde_json::json!({"version": 9, "state": "x", "region": "region-secret"});
        let cases = [
            (None, "telecom_provenance_legacy"),
            (
                Some(PersistedTelecomMarker::Legacy.restore()),
                "telecom_provenance_legacy",
            ),
            (
                Some(marker_from_json(secret.clone()).restore()),
                "telecom_provenance_unreadable",
            ),
            (
                Some(marker_from_json(serde_json::json!("region-secret")).restore()),
                "telecom_provenance_unreadable",
            ),
        ];
        for (restore, word) in cases {
            let refusal = gate_provenance(restore.as_ref()).expect_err("must refuse");
            assert_eq!(refusal.reason(), word);
            assert!(
                !refusal.detail().contains("region-secret"),
                "refusal must not leak marker contents: {}",
                refusal.detail()
            );
        }
    }

    /// I1: the unanswered tail's gate input is the seed's own typed carrier
    /// (via `unanswered_seed_provenance`), never an inference. Ordinary and
    /// Public carriers pass; no carrier, an unreadable one, or one for another
    /// turn refuse; a lookalike `UserMessage` metadata can not matter because
    /// the reducer never reads it.
    #[test]
    fn an_unanswered_seed_is_gated_on_its_typed_carrier_only() {
        use crate::gateway::telecom::persisted_marker::PersistedTelecomMarker as M;
        let turn = uuid::Uuid::new_v4();
        let rec = |seq, event| SessionEventRecord {
            seq,
            event,
            created_at_ms: 1,
        };
        let user = |turn_id| SessionEvent::UserMessage {
            turn_id,
            content: crate::session::events::MessageContent {
                text: "x".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: 1,
            synthetic: false,
            author_user_id: None,
        };
        let carrier = |turn_id, m| SessionEvent::SeedProvenance {
            execution: None,
            local_only: false,
            handoff: None,
            turn_id,
            source_run_id: None,
            loop_wakeup: None,
            telecom_provenance: m,
            at: 1,
        };
        let gate = |log: Vec<SessionEventRecord>| {
            let restore = unanswered_seed_provenance(&log, 2).restore();
            gate_provenance(Some(&restore)).map(|ctx| ctx.is_some())
        };
        // Ordinary carrier -> resumes, no public context.
        assert_eq!(
            gate(vec![rec(1, carrier(turn, M::Ordinary)), rec(2, user(turn))]),
            Ok(false)
        );
        // No carrier (pre-carrier seed) -> refused as legacy.
        let legacy = gate(vec![rec(2, user(turn))]).expect_err("legacy refuses");
        assert_eq!(legacy.reason(), "telecom_provenance_legacy");
        // Carrier naming another turn -> refused, never borrowed.
        assert!(gate(vec![
            rec(1, carrier(uuid::Uuid::new_v4(), M::Ordinary)),
            rec(2, user(turn))
        ])
        .is_err());
        // Unknown / Corrupt carriers -> refused as unreadable.
        for bad in [
            serde_json::from_value::<M>(serde_json::json!({"version": 99})).unwrap(),
            serde_json::from_value::<M>(serde_json::json!("junk")).unwrap(),
        ] {
            let r = gate(vec![rec(1, carrier(turn, bad)), rec(2, user(turn))])
                .expect_err("unreadable refuses");
            assert_eq!(r.reason(), "telecom_provenance_unreadable");
        }
    }

    fn admit_with_plan(plan: &ResumePlan) -> Result<RunRequest, ResumeRefusal> {
        let session_id = crate::routing::session_key::SessionKey::Main {
            agent_id: "main".to_string(),
            main_key: crate::routing::session_key::DEFAULT_MAIN_KEY.to_string(),
            epoch: 0,
        };
        admit_resume(
            |_| unreachable!("authority must not be consulted before provenance is proven"),
            || false,
            None,
            HashMap::new(),
            &session_id,
            None,
            None,
            plan,
        )
    }

    /// Defense in depth: `admit_resume` refuses an unproven marker BEFORE it
    /// resolves fire-time authority (the resolver here panics if called).
    #[test]
    fn admit_resume_refuses_unproven_provenance_before_consulting_authority() {
        use crate::gateway::telecom::persisted_marker::{MarkerRestore, PersistedTelecomMarker};
        for restore in [
            None,
            Some(PersistedTelecomMarker::Legacy.restore()),
            Some(marker_from_json(serde_json::json!({"version": 2, "state": "public"})).restore()),
            Some(marker_from_json(serde_json::json!({"version": 1})).restore()),
        ] {
            let plan = ResumePlan {
                telecom_restore: restore,
                ..ResumePlan::default()
            };
            let err = admit_with_plan(&plan).expect_err("refused");
            assert!(err.reason().starts_with("telecom_provenance_"), "{err:?}");
        }
        let _ = MarkerRestore::Ordinary;
    }

    /// A restored Public marker lands on the returned `RunRequest`, byte for
    /// byte the context that was journaled; Ordinary restores `None`.
    #[test]
    fn admit_resume_restores_public_into_the_request() {
        use crate::gateway::telecom::persisted_marker::MarkerRestore;
        let ctx = public_ctx();
        let public = ResumePlan {
            telecom_restore: Some(MarkerRestore::Public(ctx.clone())),
            ..ResumePlan::default()
        };
        // Authority resolves for real in the positive path.
        let session_id = crate::routing::session_key::SessionKey::Main {
            agent_id: "main".to_string(),
            main_key: crate::routing::session_key::DEFAULT_MAIN_KEY.to_string(),
            epoch: 0,
        };
        let go = |plan: &ResumePlan| {
            admit_resume(
                |s| crate::scope::authority::resolve_with(None, &s),
                || false,
                None,
                HashMap::new(),
                &session_id,
                None,
                None,
                plan,
            )
        };
        assert_eq!(go(&public).expect("admitted").telecom_public, Some(ctx));
        let ordinary = ResumePlan {
            telecom_restore: Some(MarkerRestore::Ordinary),
            ..ResumePlan::default()
        };
        assert_eq!(go(&ordinary).expect("admitted").telecom_public, None);
    }

    #[test]
    fn a_refused_or_unknown_authority_is_its_own_refusal() {
        use crate::gateway::fire_gate::FireVerdict;
        assert!(matches!(
            resume_authority(FireVerdict::Refused("principal deactivated".into())),
            Err(ResumeRefusal::AuthorityRefused(ref r)) if r.contains("deactivated")
        ));
        assert!(matches!(
            resume_authority(FireVerdict::Unknown("disk I/O".into())),
            Err(ResumeRefusal::AuthorityUnknown(_))
        ));
        assert!(resume_authority(FireVerdict::Proceed).is_ok());
    }

    #[test]
    fn an_unknown_authority_never_spends_an_attempt_or_reaches_the_crash_loop_cap() {
        use crate::gateway::fire_gate::FireVerdict;
        let config = ResumeConfig::default();
        let max_attempts = config.max_attempts;
        for attempts in 0..=max_attempts + 2 {
            assert_eq!(
                attempt_gate(
                    FireVerdict::Unknown("authority unknown: disk I/O".into()),
                    attempts,
                    &config,
                    false,
                    0
                ),
                AttemptGate::HoldUnspent("authority unknown: disk I/O".into()),
                "attempts = {attempts}: an unknown authority must neither stamp nor abandon"
            );
        }
    }

    /// N4: a refused-authority settle is counted CLOSED (`abandoned`, which is
    /// what the run is after its `RunFinished { Abandoned }`), and its refusal
    /// entry keeps the full reason plus what the user can do next.
    #[test]
    fn a_refused_settle_is_counted_closed_and_says_what_to_do_next() {
        let session = SessionId::main("main");
        let mut report = ResumeReport::default();
        let _ = record_refused_settle(
            &session,
            "principal deactivated — session owner `u-bob`",
            &mut report,
        );
        assert_eq!(report.abandoned, 1, "a settled run is closed, not pending");
        let [(_, ResumeRefusal::AuthorityRefused(detail))] = report.refused.as_slice() else {
            panic!(
                "one AuthorityRefused entry expected, got {:?}",
                report.refused
            );
        };
        assert!(
            detail.contains("principal deactivated — session owner `u-bob`"),
            "{detail}"
        );
        assert!(detail.contains("send the message again"), "{detail}");
    }

    /// N5: the sentence the conversation reads — in-band and on the origin
    /// channel, i.e. by every room participant — names nobody and discloses
    /// no account status; the operator's copy is the report entry above.
    #[test]
    fn the_refused_settle_notice_names_nobody() {
        let mut report = ResumeReport::default();
        let notice = record_refused_settle(
            &SessionId::main("main"),
            "principal deactivated — session owner `u-bob`",
            &mut report,
        );
        for private in ["u-bob", "deactivated", "gone", "principal"] {
            assert!(
                !notice.contains(private),
                "the public notice leaks {private:?}: {notice}"
            );
        }
        let rendered = Abandoned::InterruptedRun.notice(&notice, aleph_i18n::Locale::En);
        assert!(!rendered.contains("u-bob"), "{rendered}");
    }

    #[test]
    fn a_refused_authority_settles_once_without_spending_an_attempt() {
        use crate::gateway::fire_gate::FireVerdict;
        let config = ResumeConfig::default();
        let max_attempts = config.max_attempts;
        let reason = "principal deactivated — session owner `u-bob`";
        for attempts in [0, max_attempts, max_attempts + 1] {
            assert_eq!(
                attempt_gate(
                    FireVerdict::Refused(reason.into()),
                    attempts,
                    &config,
                    false,
                    0
                ),
                AttemptGate::SettleRefused(reason.into()),
                "attempts = {attempts}"
            );
        }
        assert_eq!(
            attempt_gate(FireVerdict::Proceed, 1, &config, false, 0),
            AttemptGate::Stamp(2),
            "a granted resume stamps the next ordinal"
        );
        assert_eq!(
            attempt_gate(FireVerdict::Proceed, max_attempts, &config, false, 0),
            AttemptGate::Hold(HoldReason::AttemptLimit),
            "the crash-loop cap still applies to a granted resume"
        );
    }

    /// A legacy (pre-P1) row, or no row at all, stamps nothing — the resume
    /// behaves exactly as it did before, rather than guessing an attribution.
    #[test]
    fn a_legacy_session_resumes_unscoped_exactly_as_before() {
        use crate::gateway::session_store::types::SessionMetadata;

        for meta in [
            resume_metadata(None, None),
            resume_metadata(None, Some(&SessionMetadata::default())),
        ] {
            assert!(crate::scope::scope_from_metadata(&meta).is_none());
            assert_eq!(meta.get("resume").map(String::as_str), Some("true"));
            assert!(!meta.contains_key("project_root"));
        }
    }

    /// The units that recover themselves must be excluded, and everything a
    /// human talks to must not be. Asserted through the predicate the scan
    /// loop actually calls, and (for teams) through the constructor the
    /// dispatcher actually uses.
    #[test]
    fn sessions_with_their_own_scheduler_are_not_resumed_here() {
        use crate::routing::session_key::DmScope;

        for key in [
            SessionId::task("main", CRON_TASK_TYPE, "daily-summary"),
            SessionId::task("main", HEARTBEAT_TASK_TYPE, "hb-1"),
            SessionId::task(
                "worker",
                crate::teams::run_mode::TEAM_TASK_TASK_TYPE,
                "task-1",
            ),
            SessionId::task(
                "worker",
                crate::teams::run_mode::TEAM_CHAT_TASK_TYPE,
                "squad",
            ),
        ] {
            assert!(
                has_own_scheduler(&key),
                "{} owns its recovery and must not be double-driven",
                key.to_key_string()
            );
        }

        for key in [
            SessionId::main("alice"),
            SessionId::dm("alice", "telegram", "u1", DmScope::PerPeer),
            SessionId::task("main", "a2a", "job-1"),
            SessionId::task("main", "webhook", "hook-1"),
        ] {
            assert!(
                !has_own_scheduler(&key),
                "{} has no other recovery path — excluding it loses the run",
                key.to_key_string()
            );
        }
    }

    /// The Unanswered arm retriggers a conversation somebody is waiting on:
    /// not a unit that re-runs by its own rule, and not a sub-agent child or
    /// an ephemeral side session (A7: children are reported, never re-driven;
    /// nobody waits on an ephemeral session).
    #[test]
    fn unanswered_eligibility_excludes_scheduled_child_and_ephemeral_sessions() {
        use crate::routing::session_key::DmScope;

        for key in [
            SessionId::main("alice"),
            SessionId::dm("alice", "telegram", "u1", DmScope::PerPeer),
            SessionId::task("main", "webhook", "hook-1"),
        ] {
            assert!(
                unanswered_eligible(&key),
                "{} is a conversation with a user waiting on it",
                key.to_key_string()
            );
        }
        for key in [
            SessionId::task("main", CRON_TASK_TYPE, "daily-summary"),
            SessionId::task("main", HEARTBEAT_TASK_TYPE, "hb-1"),
            SessionId::subagent(SessionId::main("alice"), "child-1"),
            SessionId::ephemeral("alice"),
        ] {
            assert!(
                !unanswered_eligible(&key),
                "{} must not be retriggered for an unanswered seed",
                key.to_key_string()
            );
        }
    }

    /// The two things `abandon` gives up on get two true sentences. The
    /// unanswered arm must never tell the user an "interrupted run" was
    /// abandoned in a session where no run existed (criterion #17: the wrong
    /// label is dearer than the missing one), and both must carry the reason.
    #[test]
    fn the_abandon_sentences_name_the_thing_that_was_abandoned() {
        let run = Abandoned::InterruptedRun.notice("too old", aleph_i18n::Locale::ZhHans);
        let message = Abandoned::UnansweredMessage.notice("too old", aleph_i18n::Locale::ZhHans);
        assert!(
            run.contains("被中断的任务") && run.contains("too old"),
            "{run}"
        );
        assert!(
            !message.contains("被中断的任务") && message.contains("尚未开始处理"),
            "{message}"
        );
        assert!(message.contains("too old"), "{message}");
        assert_ne!(run, message);

        let run_goal = Abandoned::InterruptedRun.goal_note("capped");
        let message_goal = Abandoned::UnansweredMessage.goal_note("capped");
        assert!(run_goal.contains("interrupted run") && run_goal.contains("capped"));
        assert!(
            !message_goal.contains("interrupted run") && message_goal.contains("capped"),
            "{message_goal}"
        );
        assert!(
            run_goal.contains("Re-set the goal") && message_goal.contains("Re-set the goal"),
            "both tell the user what to do next"
        );
    }

    /// `CRON_TASK_TYPE` / `HEARTBEAT_TASK_TYPE` are re-declared here because
    /// their producers export no constant. A re-declaration that drifts is
    /// silent (the exclusion simply stops matching and the double-drive
    /// returns), so pin them to the producers' source. Source-level on
    /// purpose: at runtime a key built from a drifted literal is
    /// indistinguishable from a correct one.
    #[test]
    fn the_delegated_task_types_match_their_producers() {
        for (path, task_type) in [
            ("src/tasks/cron/executor.rs", CRON_TASK_TYPE),
            ("src/tasks/heartbeat/executor.rs", HEARTBEAT_TASK_TYPE),
        ] {
            let src = std::fs::read_to_string(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path),
            )
            .unwrap_or_else(|e| panic!("{path} must be readable: {e}"));
            // The producer shape is `SessionKey::task(agent, "<type>", id)`,
            // so the literal always sits between two commas.
            assert!(
                src.contains(&format!(", \"{task_type}\", ")),
                "{path} no longer builds its session key with \"{task_type}\" — \
                 `has_own_scheduler` has drifted from the producer and the boot \
                 resume is double-driving that scheduler again"
            );
        }
    }

    /// §Phase 2B S5 happy path: a `Ready` permit drives one dangling call
    /// through the full fence — claim → invoke → commit → re-reduce — against
    /// the real in-memory store.
    ///
    #[tokio::test]
    async fn resume_considers_later_eligible_dispatch_after_refusal() {
        use crate::gateway::event_bus::GatewayEventBus;
        use crate::gateway::event_emitter::EventEmitter;
        use crate::gateway::execution_engine::{ExecutionError, RunStatus};
        use crate::gateway::session_store::file_backend::{
            FileSessionStore, FileSessionStoreConfig,
        };
        use crate::gateway::session_store::SessionStore;
        use crate::session::replay::{
            fixtures::{append_candidate, replay_store},
            ReplayCandidate, ReplayInvoker, ReplayPermit,
        };
        use crate::session::store::ReplayClaim;
        use crate::session::tool_execution::ToolExecutionKey;
        use crate::tools::descriptor::{
            ReplayContractFingerprint, ReplayPolicy, ToolCallIdentity, SCHEMA_VERSION,
        };
        use async_trait::async_trait;
        use futures::future::BoxFuture;
        use std::sync::atomic::{AtomicBool, Ordering};

        // Unused by the replay pass, but `ResumeCoordinator::new` requires a
        // real collaborator. A no-op suffices: `replay_dangling_calls` touches
        // only `self.event_store` and `self.replay_preparer`.
        struct NoopAdapter;
        #[async_trait]
        impl ExecutionAdapter for NoopAdapter {
            async fn execute(
                &self,
                _request: RunRequest,
                _agent: Arc<AgentInstance>,
                _emitter: Arc<dyn EventEmitter + Send + Sync>,
            ) -> Result<(), ExecutionError> {
                Ok(())
            }
            async fn cancel(&self, run_id: &str) -> Result<(), ExecutionError> {
                Err(ExecutionError::RunNotFound(run_id.to_string()))
            }
            async fn get_status(&self, _run_id: &str) -> Option<RunStatus> {
                None
            }
            async fn active_run_count(&self) -> usize {
                0
            }
        }

        struct SelectivePreparer {
            fired: Arc<AtomicBool>,
        }
        impl ReplayPreparer for SelectivePreparer {
            fn prepare(&self, session: &SessionId, candidate: &ReplayCandidate) -> ReplayPrepare {
                if candidate.tool_name == "refused" {
                    return ReplayPrepare::Refused;
                }
                ReplayPrepare::Ready(ReplayPermit::new(
                    session.clone(),
                    candidate.clone(),
                    Box::new(FakeInvoker {
                        key: candidate.dispatch.key.clone(),
                        fired: self.fired.clone(),
                    }),
                ))
            }
        }
        struct FakeInvoker {
            key: ToolExecutionKey,
            fired: Arc<AtomicBool>,
        }
        impl ReplayInvoker for FakeInvoker {
            fn invoke<'a>(
                self: Box<Self>,
                _store: &'a dyn SessionEventStore,
                _claim: &'a ReplayClaim,
            ) -> BoxFuture<'a, Result<ReplayInvocation, SessionError>> {
                Box::pin(async move {
                    assert!(!self.fired.swap(true, Ordering::SeqCst));
                    Ok(ReplayInvocation::Outcome(
                        crate::session::replay::ReplayOutcome::new(
                            SessionEvent::ToolResult {
                                turn_id: self.key.turn_id,
                                call_id: self.key.call_id,
                                output: ToolOutput {
                                    value: serde_json::json!({"replayed": true}),
                                    metadata: Default::default(),
                                },
                                at: now_ms(),
                            },
                            || true,
                        ),
                    ))
                })
            }
        }

        let sid = SessionId::main("replay-happy");
        let store = Arc::new(replay_store(&sid).await);
        let identity = ToolCallIdentity {
            schema_version: SCHEMA_VERSION,
            revision: 1,
            replay_policy: ReplayPolicy::Safe,
            replay_contract_fingerprint: Some(
                ReplayContractFingerprint::parse(&format!("v1:{}", "b".repeat(64))).unwrap(),
            ),
        };
        use crate::session::events::Durability;
        use crate::session::tool_execution::{ToolExecutionAttempt, ToolExecutionInputEvidence};
        let at = now_ms();
        let key = ToolExecutionKey {
            turn_id: TurnId::new_v4(),
            call_id: "native-call".into(),
        };
        store
            .append_batch(
                &sid,
                2,
                &[
                    (
                        SessionEvent::ToolCallRequested {
                            turn_id: key.turn_id,
                            call_id: key.call_id.clone(),
                            name: "bash".into(),
                            input: serde_json::json!({}),
                            identity: None,
                            at,
                        },
                        at,
                    ),
                    (
                        SessionEvent::ToolExecutionTracked {
                            key: key.clone(),
                            parent: None,
                            operation_owner_user_id: None,
                            at,
                        },
                        at,
                    ),
                ],
                None,
                Durability::Barrier,
            )
            .await
            .unwrap();
        store
            .append_tool_execution(
                &sid,
                &SessionEvent::ToolExecutionAdmitted {
                    key,
                    attempt: ToolExecutionAttempt {
                        attempt_id: uuid::Uuid::new_v4(),
                        target: crate::capability::descriptor::CapabilityId {
                            namespace: crate::capability::backend::TOOL_NAMESPACE.into(),
                            name: "bash".into(),
                        },
                        input: ToolExecutionInputEvidence::Withheld,
                        owner_generation: None,
                        replay: None,
                    },
                    at,
                },
                at,
            )
            .await
            .unwrap();
        for (id, name) in [("dangling-1", "refused"), ("dangling-2", "accepted")] {
            append_candidate(
                &store,
                &sid,
                ToolExecutionKey {
                    turn_id: TurnId::new_v4(),
                    call_id: id.into(),
                },
                name,
                serde_json::json!({}),
                identity,
            )
            .await;
        }
        let reduction =
            reduce_recovery_run(&store.load_recovery_events(&sid).await.unwrap()).unwrap();
        assert_eq!(reduction.dangling.len(), 3);

        let dir = tempfile::tempdir().unwrap();
        let sessions: Arc<dyn SessionStore> = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: dir.path().to_path_buf(),
                ..Default::default()
            })
            .unwrap(),
        );
        let fired = Arc::new(AtomicBool::new(false));
        let coordinator = ResumeCoordinator::new(
            store.clone(),
            ResumeConfig::default(),
            Arc::new(NoopAdapter) as Arc<dyn ExecutionAdapter>,
            Arc::new(AgentRegistry::new()),
            sessions,
            Arc::new(GatewayEventBus::new()),
        )
        .with_replay_preparer(Arc::new(SelectivePreparer {
            fired: fired.clone(),
        }));

        let mut report = ResumeReport::default();
        let reduction = coordinator
            .answer_verified_calls(&sid, reduction, &["native-call".into()], &mut report)
            .await
            .unwrap();
        assert_eq!(reduction.dangling.len(), 2);
        assert!(
            matches!(&store.load_all_events(&sid).await.unwrap().last().unwrap().event, SessionEvent::ToolResult{call_id,output,..} if call_id=="native-call" && output.value["status"]=="verified")
        );
        let next = coordinator
            .replay_dangling_calls(&sid, reduction, ReplayRunContext::Fixture, &mut report)
            .await
            .unwrap();

        assert_eq!(
            report.replayed, 1,
            "the committed Executed outcome must be counted"
        );
        assert!(
            fired.load(Ordering::SeqCst),
            "the fake handler must have run"
        );
        assert_eq!(next.dangling.len(), 1);
        assert_eq!(next.dangling[0].call_id, "dangling-1");
        let all = store.load_all_events(&sid).await.unwrap();
        assert!(matches!(&all.last().unwrap().event,
            SessionEvent::ToolResult { call_id, .. } if call_id == "dangling-2"
        ));
    }
}

#[cfg(test)]
mod handoff_tests;
mod view;
#[cfg(unix)]
pub(crate) use view::visible_snapshot;
pub(crate) use view::{recovery_view, ResumeSurface};
