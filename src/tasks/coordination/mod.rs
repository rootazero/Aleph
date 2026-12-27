//! Task coordination data models and store trait
//!
//! Provides the foundational types for coordinated tasks:
//! - `CoordTask`: A unit of work assigned to an agent
//! - `CoordTaskStore`: Async persistence trait for tasks

use crate::config::types::policies::SessionMode;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

pub mod acceptance;
pub(crate) mod child_run;
pub mod dag;
pub(crate) mod launch;
mod personal;
pub mod recovery;
pub mod retry;
mod scope;
pub use scope::TaskScope;
pub mod run;
pub mod runtime;
pub mod scheduler;
pub mod store;
pub use store::launch::{CompiledLaunch, MaterializedWorkflow};
pub mod timeout;

// ---------------------------------------------------------------------------
// Type aliases
// ---------------------------------------------------------------------------

pub type CoordTaskId = String;
pub type AgentId = String;

// ---------------------------------------------------------------------------
// Priority
// ---------------------------------------------------------------------------

#[non_exhaustive]
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
    Critical,
}

impl Priority {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }

    #[must_use]
    pub fn from_stored(s: &str) -> Option<Self> {
        match s {
            "low" => Some(Self::Low),
            "normal" => Some(Self::Normal),
            "high" => Some(Self::High),
            "critical" => Some(Self::Critical),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// CoordTaskStatus
// ---------------------------------------------------------------------------

/// Lifecycle status of a coordination task.
///
/// `Blocked` is **derived dynamically** at query time when a task has
/// unresolved dependencies — it is never stored in the database.
///
/// `WaitingReview` and `Skipped` are openteams-parity additions (Phase C):
/// a finished run that needs human/lead-agent approval before downstream
/// tasks unblock, and a manual "not-needed" marker that still counts as
/// satisfied for dependency resolution.
///
/// `Paused` is a R3 task-level control state. The dispatcher only claims
/// tasks with `status = 'pending'`, so a paused task is naturally skipped
/// without any conditional in the scheduler. Downstream dependents stay
/// blocked because Paused does NOT satisfy dependencies.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordTaskStatus {
    #[default]
    Pending,
    Blocked,
    InProgress,
    /// The run finished but a reviewer must approve before downstream
    /// dependents unblock. Set by the dispatcher on member-run completion
    /// when `lead_review_required` is true on the task metadata.
    WaitingReview,
    Completed,
    Failed,
    Cancelled,
    /// Manually marked as not-required. Treated as "satisfied" for
    /// dependency resolution (downstream tasks unblock).
    Skipped,
    /// Manually paused. Dispatcher does not claim until resumed.
    /// Does NOT satisfy downstream dependency — dependents stay blocked.
    /// A task paused from `WaitingReview` carries a [`PAUSED_FROM_KEY`]
    /// stamp so resume restores the review gate instead of re-executing.
    Paused,
    /// **Derived** (like `Blocked`, never stored): a pending task that has at
    /// least one dependency in a terminal non-satisfying state (`Failed` or
    /// `Cancelled`). Such a task can never become runnable on its own — it is
    /// distinct from `Blocked` (still waiting on deps that may yet complete).
    /// This is pure visibility for the leader/panel; the dispatcher takes NO
    /// automatic recovery action (that decision is the leader's, per R7/R10).
    Unsatisfiable,
}

impl CoordTaskStatus {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Blocked => "blocked",
            Self::InProgress => "in_progress",
            Self::WaitingReview => "waiting_review",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Skipped => "skipped",
            Self::Paused => "paused",
            Self::Unsatisfiable => "unsatisfiable",
        }
    }

    /// Deserialize from a stored string value.
    ///
    /// `"blocked"` and `"unsatisfiable"` are intentionally excluded — both are
    /// derived dynamically at query time and never appear in persistent storage.
    #[must_use]
    pub fn from_stored(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            // "blocked" is never stored — it is derived at query time
            "in_progress" => Some(Self::InProgress),
            "waiting_review" => Some(Self::WaitingReview),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            "skipped" => Some(Self::Skipped),
            "paused" => Some(Self::Paused),
            _ => None,
        }
    }

    /// Parse a user/RPC-facing status FILTER string: the full 10-variant
    /// vocabulary, including the derived `blocked`/`unsatisfiable` (which
    /// `from_stored` deliberately rejects — a filter may match against derived
    /// statuses, a write may not). Single source for every status-filter
    /// surface (`teams.list_tasks`, `teams.workflow.export_canvas`, the
    /// `team_workflow_canvas` tool); callers reject `None` explicitly instead
    /// of silently dropping the filter.
    #[must_use]
    pub fn from_filter_str(s: &str) -> Option<Self> {
        match s {
            "blocked" => Some(Self::Blocked),
            "unsatisfiable" => Some(Self::Unsatisfiable),
            other => Self::from_stored(other),
        }
    }

    /// Whether this status satisfies a downstream dependency — i.e. a
    /// task whose `blocked_by` set contains a task with this status no
    /// longer waits on it. Completed and Skipped both satisfy; all
    /// other statuses (including Failed) leave the dependent blocked.
    #[must_use]
    pub const fn satisfies_dependency(&self) -> bool {
        matches!(self, Self::Completed | Self::Skipped)
    }

    /// Whether this status is a derived "not yet runnable because of
    /// dependencies" state — either `Blocked` (deps may still complete) or
    /// `Unsatisfiable` (a dep terminally failed). Consumers that group these
    /// two together (e.g. a kanban "Blocked" column) use this so the
    /// `Unsatisfiable` refinement never makes a task disappear from view.
    #[must_use]
    pub const fn is_blocked_like(&self) -> bool {
        matches!(self, Self::Blocked | Self::Unsatisfiable)
    }

    /// Whether this is a **stored terminal** state: the task's outcome is
    /// decided and no dispatcher action can or should follow. Used as the
    /// sticky guard on write-back paths — a task an operator/tool moved to a
    /// terminal state mid-flight must never be resurrected or overwritten by
    /// the run that was still executing it.
    ///
    /// `WaitingReview` is deliberately NOT terminal (parked for a verdict);
    /// `Unsatisfiable` is derived, never stored, so it cannot appear on the
    /// write-back paths this guards (see [`Self::is_settled`] for the
    /// observer-side notion that includes it).
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Skipped
        )
    }

    /// Whether this status is **settled** from an observer's point of view:
    /// terminal, or structurally dead (`Unsatisfiable` — a dependency
    /// terminally failed, so the task can never run unless a lead retry of
    /// the failed parent re-derives it back to `Blocked`). "All tasks
    /// settled" is the honest completion predicate for a team / workflow run;
    /// using [`Self::is_terminal`] there would wait forever on the
    /// unsatisfiable corpses a failed step leaves behind.
    #[must_use]
    pub const fn is_settled(&self) -> bool {
        self.is_terminal() || matches!(self, Self::Unsatisfiable)
    }
}

impl std::fmt::Display for CoordTaskStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ---------------------------------------------------------------------------
// CoordTask
// ---------------------------------------------------------------------------

/// A unit of coordinated work.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoordTask {
    /// Decoded from immutable columns, never from metadata or agent identity.
    #[serde(default)]
    pub scope: TaskScope,
    pub id: CoordTaskId,
    pub team_id: Option<String>,
    pub subject: String,
    pub description: String,
    pub status: CoordTaskStatus,
    pub owner: Option<AgentId>,
    pub priority: Priority,
    pub result: Option<String>,
    pub metadata: serde_json::Value,
    /// Original dependency list (immutable after creation, for display/audit)
    pub dependencies: Vec<CoordTaskId>,
    pub created_at: u64,
    pub started_at: Option<u64>,
    pub completed_at: Option<u64>,
    pub locked_by: Option<String>,
    pub locked_at: Option<u64>,
    #[serde(skip)]
    pub(crate) claim_id: Option<ClaimId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClaimId(String);

impl ClaimId {
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone)]
pub struct ClaimedTask {
    task: CoordTask,
    claim: ClaimId,
}

impl ClaimedTask {
    pub(crate) fn claim_id(&self) -> &ClaimId {
        &self.claim
    }
}

impl std::ops::Deref for ClaimedTask {
    type Target = CoordTask;

    fn deref(&self) -> &CoordTask {
        &self.task
    }
}

#[derive(Serialize, Deserialize)]
pub struct ScheduledRunOutcome {
    pub(crate) status: TaskRunStatus,
    pub(crate) summary: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) update: CoordTaskUpdate,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SettlementDisposition {
    Applied,
    Stale,
}

/// All dispatcher steps of one Workflow run, read from one database snapshot.
#[derive(Debug)]
pub struct WorkflowSettlementSnapshot {
    pub tasks: Vec<CoordTask>,
}

// ---------------------------------------------------------------------------
// Input / update / filter types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskObservationCut {
    pub epoch: [u8; 16],
    pub revision: i64,
}

/// A revision in one incarnation of a canonical task's status history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSettlementCut {
    pub incarnation: [u8; 16],
    pub revision: i64,
}

/// The bounded status evidence read alongside a task in one snapshot.
#[derive(Debug)]
pub struct TaskSettlementSnapshot {
    pub cut: TaskSettlementCut,
    pub latest_terminal_revisions: Vec<(CoordTaskStatus, i64)>,
}

#[derive(Debug)]
pub enum TaskObservation {
    Snapshot {
        cut: TaskObservationCut,
        tasks: Vec<CoordTask>,
        truncated: bool,
        changed_task_ids: Vec<CoordTaskId>,
    },
    Unchanged {
        cut: TaskObservationCut,
    },
    ResyncRequired,
}

#[derive(Debug, Clone, Serialize)]
pub struct NewCoordTask {
    pub team_id: Option<String>,
    pub subject: String,
    pub description: String,
    pub owner: Option<AgentId>,
    pub priority: Priority,
    pub blocked_by: Vec<CoordTaskId>,
    pub metadata: serde_json::Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CoordTaskUpdate {
    pub status: Option<CoordTaskStatus>,
    pub owner: Option<AgentId>,
    pub result: Option<String>,
    pub metadata: Option<TaskMetadataUpdate>,
}

pub(crate) const EXECUTION_MODE_KEY: &str = "execution_mode";

/// Read a concrete declaration at write time and recheck availability at dispatch.
pub(crate) fn task_execution_mode(
    metadata: &serde_json::Value,
) -> crate::error::Result<Option<SessionMode>> {
    use crate::error::AlephError;

    let Some(value) = metadata.get(EXECUTION_MODE_KEY) else {
        return Ok(None);
    };
    let mode = value
        .as_str()
        .and_then(SessionMode::from_id)
        .ok_or_else(|| {
            AlephError::invalid_input("metadata.execution_mode must be a concrete mode ID")
        })?;
    crate::capability::mode::require_mode(mode)
        .map(Some)
        .map_err(AlephError::invalid_input)
}

pub const MANAGED_BY_KEY: &str = "managed_by";
pub const MANAGED_BY_DISPATCHER: &str = "dispatcher";

pub(crate) fn managed_by_dispatcher(metadata: &serde_json::Value) -> bool {
    metadata
        .get(MANAGED_BY_KEY)
        .and_then(serde_json::Value::as_str)
        == Some(MANAGED_BY_DISPATCHER)
}

/// Shallow patch applied to the current stored metadata in a write transaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskMetadataUpdate(pub serde_json::Value);

/// Shallow JSON merge-patch (RFC 7386 semantics, one level deep) for task
/// metadata: `patch`'s top-level keys are laid over a clone of `existing`;
/// a `null` patch value deletes the key; keys absent from the patch are
/// preserved. A non-object `patch` (or non-object `existing`) replaces
/// wholesale — the caller explicitly sent a scalar and gets literal
/// behaviour. Pure; the single source both metadata-patching boundaries
/// (`task_update` tool, `teams.update_task` RPC) share — through
/// [`merge_boundary_metadata_patch`], which adds the author pin — so their
/// semantics cannot drift.
#[must_use]
pub fn merge_metadata_patch(
    existing: &serde_json::Value,
    patch: serde_json::Value,
) -> serde_json::Value {
    let serde_json::Value::Object(patch_map) = patch else {
        return patch; // scalar/array patch: explicit wholesale replace
    };
    let mut merged = match existing {
        serde_json::Value::Object(map) => map.clone(),
        _ => serde_json::Map::new(),
    };
    for (key, value) in patch_map {
        if value.is_null() {
            merged.remove(&key);
        } else {
            merged.insert(key, value);
        }
    }
    serde_json::Value::Object(merged)
}

/// Stamp [`AUTHOR_USER_KEY`](crate::gateway::execution_engine::AUTHOR_USER_KEY)
/// onto a new task's metadata (round 11, N1). The single entry point is
/// `CoordTaskStore::create_task`, which covers every `NewCoordTask { .. }`
/// producer without touching them — the same "stamp at the store" precedent
/// `SqliteTeamStore::create_team` uses for the team owner.
///
/// The author is [`crate::gateway::visibility::ambient_principal`] — the live
/// speaker, else the owner (`CALLER_USER` for an RPC, the run's scope owner
/// for a tool call). Deliberately NOT `visibility::ambient_actor()`: its
/// third fallback is the TURN_CONTEXT **agent id**, and an agent id stamped
/// as an author makes the dispatcher's fire-time `scope::authority::resolve`
/// look up e.g. `"main"` in the users table and pause the task as
/// "principal gone".
///
/// The ambient person ALWAYS overwrites: `teams.create_task` passes the
/// caller's free-form `metadata` straight through, and a caller-supplied
/// author would let a member borrow an admin's authority. A supplied value
/// survives only when there is no ambient person (an internal producer).
/// A non-object metadata cannot carry keys and is left alone; such a task is
/// not dispatcher-managed (`managed_by` is a key too) and so never fires.
pub fn stamp_task_author(metadata: &mut serde_json::Value) {
    let Some(author) = crate::gateway::visibility::ambient_principal() else {
        return;
    };
    let key = crate::gateway::execution_engine::AUTHOR_USER_KEY.to_string();
    match metadata {
        serde_json::Value::Object(map) => {
            map.insert(key, serde_json::Value::String(author));
        }
        serde_json::Value::Null => {
            let mut map = serde_json::Map::new();
            map.insert(key, serde_json::Value::String(author));
            *metadata = serde_json::Value::Object(map);
        }
        _ => {}
    }
}

/// [`merge_metadata_patch`] for the two UNTRUSTED boundaries (`task_update`
/// tool, `teams.update_task` RPC). The author is pinned: a patch of ANY shape
/// can neither set nor clear it. A task that has no author yet is stamped
/// with the patching person — otherwise "strip the author, re-add
/// `managed_by`" is a two-step path to the next patcher's (or the team
/// owner's) authority, each step legal on its own (criterion §14).
///
/// A non-object patch (scalar / array) still replaces the metadata wholesale,
/// as [`merge_metadata_patch`] does — every key goes EXCEPT the author: the
/// result is an object holding only the pinned (or newly stamped) author, or
/// an empty object when there is neither. A scalar cannot carry the pin, so
/// it is not kept.
#[must_use]
pub fn merge_boundary_metadata_patch(
    existing: &serde_json::Value,
    patch: serde_json::Value,
) -> serde_json::Value {
    let key = crate::gateway::execution_engine::AUTHOR_USER_KEY;
    let pinned = existing.get(key).cloned();
    let mut map = match merge_metadata_patch(existing, patch) {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    match pinned {
        Some(author) => {
            map.insert(key.to_string(), author);
        }
        None => {
            map.remove(key);
            if let Some(author) = crate::gateway::visibility::ambient_principal() {
                map.insert(key.to_string(), serde_json::Value::String(author));
            }
        }
    }
    serde_json::Value::Object(map)
}

/// Metadata key stamped when a pause parks a task from a status that a plain
/// `Resume → Pending` reset would corrupt. `Blocked`/`Unsatisfiable` are
/// derived at read time from stored `pending` (see `derive_status`), so
/// Pending restores them losslessly and they carry NO stamp. `WaitingReview`
/// is the exception: it is a real stored status on a task that already RAN —
/// flattening it to Pending makes the dispatcher re-execute finished work.
/// Pause surfaces stamp the origin status here for WaitingReview only; resume
/// restores it and clears the stamp in the same write. Read ONLY while the
/// task is `Paused` (a verdict landing mid-pause moves the task on and leaves
/// a stale-but-inert stamp behind).
pub const PAUSED_FROM_KEY: &str = "paused_from";

/// [`PAUSED_FROM_KEY`] value meaning "the user paused this step while its run
/// was still in flight".
///
/// A pause cannot stop a running member run, so `workflow(action='pause')`
/// records the *intent* here and leaves the status `InProgress` — writing
/// `Paused` over a live run would make the finalize fence discard the work.
/// The stamp is what stops `reclaim_orphaned` from silently re-dispatching the
/// step after a restart (it parks it `Paused` instead); resume clears it.
///
/// A single source because writer (`builtin_tools::workflow_tool`) and reader
/// (`tasks::coordination::scheduler::reclaim`) live in different subsystems and a
/// typo on either side fails **silently** — the pause is just quietly undone,
/// which is the exact bug the stamp exists to fix.
pub const PAUSED_FROM_IN_PROGRESS: &str = "in_progress";

/// [`PAUSED_FROM_KEY`] value meaning "the pause parked this step out of
/// `WaitingReview`" — the one status a plain `Resume → Pending` reset would
/// corrupt, because the step already RAN.
///
/// The twin of [`PAUSED_FROM_IN_PROGRESS`], and it needs a constant for the
/// same reason: writer (`builtin_tools::workflow_tool` pause) and readers
/// (`workflow_tool` resume, `builtin_tools::team::task_control`, the Panel's
/// `gateway::handlers::teams::workflow` resume) sit in three subsystems, and a
/// typo on any of them fails **silently** — the step just quietly restores to
/// Pending and re-executes finished work. It happens to spell the same word as
/// `CoordTaskStatus::WaitingReview.as_str()`, but the two are not the same
/// fact: this is a pause-origin vocabulary, not a status.
pub const PAUSED_FROM_WAITING_REVIEW: &str = "waiting_review";

/// Read the pause-origin stamp, if present. Tolerant: missing / non-string
/// reads as `None` (legacy rows paused before the stamp existed restore to
/// the Pending default).
#[must_use]
pub fn paused_from(metadata: &serde_json::Value) -> Option<&str> {
    metadata.get(PAUSED_FROM_KEY).and_then(|v| v.as_str())
}

#[derive(Debug, Clone, Default)]
pub struct CoordTaskFilter {
    pub team_id: Option<String>,
    pub status: Option<CoordTaskStatus>,
}

// ---------------------------------------------------------------------------
// CoordTaskRun — per-attempt execution record
// ---------------------------------------------------------------------------

/// Terminal status of a single task execution attempt. A task can have many
/// runs (one per dispatcher claim); this captures what each individually
/// produced so the drawer can show retry history.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskRunStatus {
    /// Run is still in flight — `ended_at` will be null.
    Running,
    /// Run finished cleanly.
    Completed,
    /// Run errored out (worker process or adapter failure).
    Failed,
    /// Run exceeded its timeout and was aborted.
    Timeout,
    /// Run never finished and its worker is gone (daemon restart or lost
    /// worker) — closed after the fact by the run-row janitor. Deliberately
    /// excluded from the retry budget (crash orphans are not the task's
    /// fault; see `fail_or_retry`).
    Abandoned,
}

impl TaskRunStatus {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Timeout => "timeout",
            Self::Abandoned => "abandoned",
        }
    }

    #[must_use]
    pub fn from_stored(s: &str) -> Option<Self> {
        match s {
            "running" => Some(Self::Running),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            "timeout" => Some(Self::Timeout),
            "abandoned" => Some(Self::Abandoned),
            _ => None,
        }
    }
}

/// The `error` text stamped on a run row closed by the **run-row janitor**
/// (`CoordTaskStore::abandon_orphaned_runs`) because its worker vanished.
///
/// [`TaskRunStatus::Abandoned`] alone cannot answer "did this task crash?":
/// the dispatcher also files a deliberately-deferred attempt (the target agent
/// was busy, so nothing was tried) under the same status, precisely so it does
/// NOT consume the retry budget. Both readings are wanted, so the two
/// populations are told
/// apart by *who closed the row*, and this constant is the single source both
/// the writer (`store::runs::abandon_orphaned_runs`) and the reader
/// (`retry::recovery_abandons_since`) share — a second copy of the sentence
/// would drift and the drift is silent (a miscounted crash-recovery budget
/// neither errors nor logs).
pub const RUN_ABANDONED_BY_JANITOR_ERROR: &str =
    "interrupted: run never finished (process restart or lost worker)";

/// Reviewer category for a step-level approval decision (Phase C).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewerKind {
    /// Approved/rejected by a human via the panel UI.
    User,
    /// Approved/rejected by the team's leader agent (programmatic review).
    LeadAgent,
    /// Auto-approved by policy (e.g. `lead_review_required` = false).
    Auto,
}

/// Verdict of a step review (Phase C).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewVerdict {
    Approved,
    Rejected,
}

impl ReviewerKind {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::User => "user",
            Self::LeadAgent => "lead_agent",
            Self::Auto => "auto",
        }
    }
    #[must_use]
    pub fn from_stored(s: &str) -> Option<Self> {
        match s {
            "user" => Some(Self::User),
            "lead_agent" => Some(Self::LeadAgent),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
}

impl ReviewVerdict {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::Rejected => "rejected",
        }
    }
    #[must_use]
    pub fn from_stored(s: &str) -> Option<Self> {
        match s {
            "approved" => Some(Self::Approved),
            "rejected" => Some(Self::Rejected),
            _ => None,
        }
    }
}

/// One execution attempt of a [`CoordTask`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoordTaskRun {
    pub id: String,
    pub task_id: CoordTaskId,
    pub agent_id: AgentId,
    pub started_at: u64,
    pub ended_at: Option<u64>,
    pub status: TaskRunStatus,
    pub summary: Option<String>,
    pub error: Option<String>,
    /// Phase C — step review verdict captured against this attempt. `None`
    /// until a reviewer acts via `teams.workflow.approve_step` /
    /// `reject_step`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_verdict: Option<ReviewVerdict>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_kind: Option<ReviewerKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_id: Option<String>,
}

// ---------------------------------------------------------------------------
// CoordTaskComment — per-task handoff note
// ---------------------------------------------------------------------------

/// A free-text comment attached to a [`CoordTask`]. Used by workers to leave
/// handoff context for downstream attempts (analogous to hermes-agent's
/// `task_comments` table), and by humans to annotate state via the panel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoordTaskComment {
    pub id: String,
    pub task_id: CoordTaskId,
    pub author: String,
    pub body: String,
    pub created_at: u64,
}

// ---------------------------------------------------------------------------
// TaskExitJournal — R3 exit journal (ClawTeam parity)
// ---------------------------------------------------------------------------

/// Structured "end-of-task" summary written by the executing agent.
///
/// `ClawTeam` parity: when an agent finishes work it is expected to write a
/// terse, machine-readable record of what it did, what it decided, what
/// artifacts it produced, and what next steps remain. The journal is
/// surfaced in the unified trace API so the panel's replay view can
/// render a one-glance decision summary instead of forcing reviewers to
/// scroll the raw run/event stream.
///
/// One journal per task (UPSERT semantics): an agent may rewrite its
/// journal between retries — only the latest version is canonical. Older
/// runs are preserved via `coord_task_runs`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskExitJournal {
    /// FK back to `coord_tasks.id`. Unique — one journal per task.
    pub task_id: CoordTaskId,
    /// Agent that authored this journal (typically the task owner).
    pub agent_id: String,
    /// Required free-text summary of what was accomplished.
    pub summary: String,
    /// Optional list of decisions made (free-text bullets). JSON array
    /// of strings, stored serialised.
    pub decisions: Vec<String>,
    /// Optional list of artifact references. Strings are flexible:
    /// artifact-IDs, file paths, URLs, anchor terms — whatever the
    /// reviewer needs to find the output.
    pub artifacts_ref: Vec<String>,
    /// Optional list of next-step recommendations.
    pub next_steps: Vec<String>,
    /// Self-rated confidence 0–100. None means agent did not estimate.
    pub confidence: Option<u8>,
    /// Wall-clock when this journal was last written.
    pub created_at: u64,
}

/// Input shape used by [`CoordTaskStore::upsert_task_journal`]. Mirrors
/// `TaskExitJournal` but omits `created_at` (server-stamped).
#[derive(Debug, Clone)]
pub struct NewTaskExitJournal {
    pub task_id: CoordTaskId,
    pub agent_id: String,
    pub summary: String,
    pub decisions: Vec<String>,
    pub artifacts_ref: Vec<String>,
    pub next_steps: Vec<String>,
    pub confidence: Option<u8>,
}

// ---------------------------------------------------------------------------
// CoordTaskStore trait
// ---------------------------------------------------------------------------

/// Manual scheduling controls shared by the tool and RPC adapters.
#[derive(Debug, Clone, Copy)]
pub enum TaskControl {
    Pause,
    Resume,
}

impl TaskControl {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
        }
    }
}

/// Scheduler transitions that claim ownership and update the task together.
#[derive(Debug, Clone, Copy)]
pub enum ScheduledClaim {
    Run,
    Clarification,
}

#[derive(Debug, Clone)]
pub struct ReviewTarget {
    task: CoordTask,
    run_id: String,
    pub(crate) workflow_permit: Option<crate::workflow::control::ReviewPermit>,
}

impl ReviewTarget {
    pub(crate) fn attempt_id(&self) -> &str {
        &self.run_id
    }
}

pub enum TaskReviewVerdict {
    Approve,
    Fail { replacement_result: Option<String> },
    Requeue,
}

pub struct TaskReviewDecision {
    pub(crate) verdict: TaskReviewVerdict,
    pub(crate) reviewer_kind: ReviewerKind,
    pub(crate) reviewer_id: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReviewDisposition {
    Applied,
    Stale,
    Unavailable,
}

impl ReviewDisposition {
    pub(crate) fn require_applied(self) -> crate::error::Result<()> {
        match self {
            Self::Applied => Ok(()),
            Self::Stale => Err(crate::error::AlephError::invalid_input(
                "review conflict: the task attempt changed",
            )),
            Self::Unavailable => Err(crate::error::AlephError::invalid_input(
                "no finished run to review",
            )),
        }
    }
}

pub(crate) fn verdict_admissible(status: CoordTaskStatus) -> bool {
    matches!(
        status,
        CoordTaskStatus::WaitingReview | CoordTaskStatus::InProgress
    )
}

/// Async persistence interface for coordination tasks.
#[async_trait]
pub trait CoordTaskStore: Send + Sync {
    /// Only confirmed questions from this principal's live root incarnation.
    async fn scoped_workflow_questions(
        &self,
        root: &str,
        principal: &str,
        scope: &str,
        session_created_at: i64,
    ) -> crate::error::Result<Vec<CoordTask>>;

    /// Trusted lineage lookup for child transcript archival.
    async fn workflow_dispatch(
        &self,
        id: &str,
    ) -> crate::error::Result<Option<store::dispatch::DispatchRef>>;
    /// Native stores have no provider lifecycle. A deferred store must hold its
    /// dependencies through materialization, including the initial team write.
    async fn admit_template(
        &self,
    ) -> crate::error::Result<Option<tokio::sync::OwnedRwLockReadGuard<()>>> {
        Ok(None)
    }

    /// Published Workflow questions waiting in this origin, plus a matching answer receipt.
    async fn workflow_questions(
        &self,
        user: &str,
        session: &str,
        receipt: Option<&str>,
    ) -> crate::error::Result<Vec<(run::RunSpec, CoordTask)>>;

    async fn run_records(
        &self,
        user: &str,
        query: run::RunQuery,
    ) -> crate::error::Result<Vec<run::RunRecord>>;
    async fn control_run(
        &self,
        user: &str,
        id: &str,
        request: &str,
        action: run::RunControl,
    ) -> crate::error::Result<()>;

    // --- Task CRUD ---

    async fn create_task(&self, task: NewCoordTask) -> crate::error::Result<CoordTask>;

    async fn create_scoped(
        &self,
        scope: &TaskScope,
        input: NewCoordTask,
    ) -> crate::error::Result<CoordTask>;

    /// Exact scope, including the step for a workflow.
    async fn list_scoped(
        &self,
        scope: &TaskScope,
        filter: CoordTaskFilter,
    ) -> crate::error::Result<Vec<CoordTask>>;
    async fn list_workflow_tasks(
        &self,
        root: &str,
        run: &str,
    ) -> crate::error::Result<Vec<CoordTask>>;
    async fn list_team_tasks(
        &self,
        filter: CoordTaskFilter,
    ) -> crate::error::Result<Vec<CoordTask>>;
    async fn control_swarm(
        &self,
        _control: &child_run::VerifiedControl,
    ) -> crate::error::Result<serde_json::Value> {
        Err(crate::error::AlephError::invalid_input(
            "Swarm controls unavailable",
        ))
    }

    /// Reserve the original human message or retire its outstanding preview.
    async fn record_launch(
        &self,
        spec: &run::RunSpec,
        action: run::LaunchAction,
    ) -> crate::error::Result<Option<run::RunReceipt>> {
        let _ = (spec, action);
        Err(crate::error::AlephError::invalid_input(
            "Launch storage unavailable",
        ))
    }

    /// Bind a request to one graph. Exact replays return the original receipt.
    async fn commit_run(
        &self,
        spec: &run::RunSpec,
        steps: Vec<run::StepDraft>,
    ) -> crate::error::Result<run::RunReceipt>;

    /// Atomically create one ordered run or return its current canonical rows
    /// in chain order on an exact replay. A changed request for the same run
    /// ID fails, even if the existing tasks have since been edited or deleted.
    ///
    /// Each input must carry `workflow_run_id` matching `run_id`, a nonempty
    /// `workflow_definition_revision` shared by the batch, and its unique
    /// logical `workflow_step` ID. All tasks belong to one team. In this method
    /// alone, `NewCoordTask::blocked_by` contains logical step IDs: empty for
    /// the first input and exactly the previous input's `workflow_step` for
    /// every later input. The store assigns stable task IDs and resolves those
    /// edges in the same transaction as the inserts. Successful replays write
    /// no rows and emit no creation events.
    async fn create_workflow_tasks(
        &self,
        run_id: &str,
        tasks: Vec<NewCoordTask>,
    ) -> crate::error::Result<Vec<CoordTask>>;

    async fn replay_launch(
        &self,
        root: &str,
        principal: &str,
        scope: &str,
        message_id: &str,
        created_at: i64,
        plan_digest: &str,
    ) -> crate::error::Result<Option<MaterializedWorkflow>>;

    async fn commit_launch(
        &self,
        graph: &CompiledLaunch,
    ) -> crate::error::Result<MaterializedWorkflow>;

    async fn archive_state(
        &self,
        run: &str,
    ) -> crate::error::Result<crate::workflow::archive::ArchiveState>;

    async fn launch_history(
        &self,
        root: &str,
        principal: &str,
        scope: &str,
    ) -> crate::error::Result<Vec<CoordTask>>;

    /// Release an ordered run only after the durable owner watch is visible.
    async fn activate_loop_launch(&self, root: &str, run: &str) -> crate::error::Result<()>;

    /// Poll an already authorized loop subscription without a live user turn.
    async fn observe_launch(&self, root: &str, run: &str) -> crate::error::Result<Vec<CoordTask>>;

    async fn launch_tasks(
        &self,
        root: &str,
        principal: &str,
        scope: &str,
        run: &str,
    ) -> crate::error::Result<Vec<CoordTask>>;

    async fn get_task(&self, id: &str) -> crate::error::Result<Option<CoordTask>>;

    /// Read a task and its durable settlement evidence from the same snapshot.
    async fn read_task_settlement(
        &self,
        id: &str,
    ) -> crate::error::Result<Option<(CoordTask, Option<TaskSettlementSnapshot>)>> {
        Ok(self.get_task(id).await?.map(|task| (task, None)))
    }
    async fn update_task(
        &self,
        id: &str,
        update: CoordTaskUpdate,
    ) -> crate::error::Result<CoordTask>;
    /// Apply a caller edit without transferring ownership of dispatcher work.
    async fn edit_task(&self, id: &str, update: CoordTaskUpdate)
        -> crate::error::Result<CoordTask>;

    /// Update a task only while its status and claim still match the observed task.
    async fn update_task_if_current(
        &self,
        observed: &CoordTask,
        update: CoordTaskUpdate,
    ) -> crate::error::Result<Option<CoordTask>>;

    /// Update the observed task and release its claim in the same transaction.
    async fn complete_claim(
        &self,
        observed: &CoordTask,
        update: CoordTaskUpdate,
    ) -> crate::error::Result<Option<CoordTask>>;

    /// Reset the observed task and release its old claim in one write.
    async fn retry_task(&self, observed: &CoordTask) -> crate::error::Result<Option<CoordTask>>;

    /// Apply a manual transition to the current stored task.
    async fn control_task(
        &self,
        id: &str,
        control: TaskControl,
    ) -> crate::error::Result<CoordTaskStatus>;

    /// Claim a selected task only while its dispatch inputs still match the stored task.
    async fn claim_scheduled_task(
        &self,
        selected: &CoordTask,
        claim: ScheduledClaim,
    ) -> crate::error::Result<Option<ClaimedTask>>;

    async fn claim_scoped(
        &self,
        scope: &TaskScope,
        selected: &CoordTask,
        claim: ScheduledClaim,
    ) -> crate::error::Result<Option<ClaimedTask>>;

    /// Whether the next native claim would continue an abandoned attempt.
    async fn recovery_pending(&self, task_id: &str) -> crate::error::Result<bool>;

    /// The interrupted native dispatch preceding this still-current claim.
    async fn interrupted_dispatch(
        &self,
        claim: &ClaimedTask,
    ) -> crate::error::Result<Option<String>>;
    async fn begin_dispatch(&self, claim: &ClaimedTask) -> crate::error::Result<bool>;
    /// Record a confirmed pre-launch refusal without authorizing automatic replay.
    async fn refuse_personal_dispatch(&self, claim: &ClaimedTask) -> crate::error::Result<bool>;
    async fn dispatch_evidence(
        &self,
        claim: &ClaimedTask,
    ) -> crate::error::Result<recovery::DispatchEvidence>;
    async fn record_dispatch_result(
        &self,
        claim: &ClaimedTask,
        outcome: &ScheduledRunOutcome,
    ) -> crate::error::Result<bool>;

    async fn settle_scheduled_run(
        &self,
        claim: &ClaimedTask,
        outcome: ScheduledRunOutcome,
    ) -> crate::error::Result<SettlementDisposition>;

    async fn read_review_target(
        &self,
        observed: &CoordTask,
    ) -> crate::error::Result<Option<ReviewTarget>>;

    async fn review_task_attempt(
        &self,
        target: ReviewTarget,
        decision: TaskReviewDecision,
    ) -> crate::error::Result<ReviewDisposition>;

    async fn submit_review(
        &self,
        observed: &CoordTask,
        decision: TaskReviewDecision,
    ) -> crate::error::Result<ReviewDisposition> {
        match self.read_review_target(observed).await? {
            Some(target) => self.review_task_attempt(target, decision).await,
            None => Ok(ReviewDisposition::Unavailable),
        }
    }

    async fn team_run_refs(
        &self,
        _team: &str,
    ) -> crate::error::Result<Vec<store::delivery::RunRef>> {
        Ok(Vec::new())
    }

    async fn task_run(&self, id: &str) -> crate::error::Result<Option<run::RunSpec>>;
    async fn select_tasks(
        &self,
        filter: CoordTaskFilter,
        selection: run::TaskSelection,
    ) -> crate::error::Result<Vec<CoordTask>>;

    async fn list_tasks(&self, filter: CoordTaskFilter) -> crate::error::Result<Vec<CoordTask>>;

    /// Page settlement run IDs in ascending order after an exclusive cursor.
    async fn list_workflow_settlement_run_ids(
        &self,
        after: Option<&str>,
        limit: std::num::NonZeroUsize,
    ) -> crate::error::Result<Vec<String>>;

    /// Read all dispatcher steps belonging to a run, including notification metadata.
    async fn load_workflow_settlement_run(
        &self,
        run_id: &str,
    ) -> crate::error::Result<Option<WorkflowSettlementSnapshot>>;

    /// Read the team task board and its revision from one database snapshot.
    async fn read_task_observation(
        &self,
        _team_id: &str,
        _after: Option<TaskObservationCut>,
    ) -> crate::error::Result<TaskObservation> {
        Ok(TaskObservation::ResyncRequired)
    }

    // --- DAG queries (read-only — dependency edges are immutable after creation) ---

    async fn get_dependencies(&self, id: &str) -> crate::error::Result<Vec<CoordTaskId>>;
    async fn get_dependents(&self, id: &str) -> crate::error::Result<Vec<CoordTaskId>>;
    /// Dependents of `settled_id` that have nothing left to wait for after that
    /// task settled: every dependency satisfied, or — for a dependent stamped
    /// [`acceptance::TOLERATE_FAILED_DEPS_METADATA_KEY`] — every remaining one
    /// terminally dead, which a failure of `settled_id` itself can bring about.
    async fn get_newly_unblocked(&self, settled_id: &str) -> crate::error::Result<Vec<CoordTask>>;

    /// Verify that every id in `blocked_by` names an existing task.
    ///
    /// Dependency edges are immutable once written (the store inserts one edge
    /// row per entry and never rewrites them), so a DANGLING edge — a typo, or
    /// an id from a task the caller cannot see — leaves the dependent
    /// `Blocked` forever: the edge never resolves, the dispatcher never claims
    /// the task, and nothing anywhere reports an error. The cycle check
    /// ([`dag`](super::dag)) cannot catch this: it asks whether an edge would
    /// CLOSE a cycle, never whether the target exists.
    ///
    /// The rule lives on the trait so every backend applies the same one.
    /// `create_task` implementations MUST call this before inserting the
    /// edges.
    async fn ensure_dependencies_exist(
        &self,
        blocked_by: &[CoordTaskId],
    ) -> crate::error::Result<()> {
        for dep_id in blocked_by {
            if self.get_task(dep_id).await?.is_none() {
                return Err(crate::error::AlephError::invalid_input(format!(
                    "dependency task '{dep_id}' does not exist"
                )));
            }
        }
        Ok(())
    }

    // --- Task locking ---

    /// Atomically acquire a lock on a task. Idempotent if the same agent already holds it.
    async fn acquire_lock(&self, task_id: &str, agent_id: &str) -> crate::error::Result<()>;
    /// Release a lock held by `agent_id`. Idempotent if already unlocked.
    async fn release_lock(&self, task_id: &str, agent_id: &str) -> crate::error::Result<()>;
    /// Release all locks older than `max_age_secs`. Returns number of locks released.
    async fn release_stale_locks(&self, max_age_secs: u64) -> crate::error::Result<usize>;

    // --- Run history ---
    // Per-attempt records let the panel drawer surface retry history rather
    // than only the final state.
    //
    // B5-03 (no-op default bodies deleted): with a single implementor
    // (`SqliteCoordTaskStore`), `cargo check` is the enforcement mechanism.
    // The previous defaults handed the dispatcher exactly the values it
    // refuses to guess — `list_task_runs -> Ok(vec![])` reads as
    // `failed_attempts = 0`, the budget predicate then returns `Retry`,
    // `jittered_backoff_secs(0, …) = 0`, `retry_not_before = now`, and
    // every future backend that inherits the defaults gets an unbounded,
    // zero-backoff retry hot loop of real member runs against the
    // provider. `record_run_review`'s default was the same shape for the
    // audit trail — an approval returns `Ok(())` and is recorded nowhere.

    /// Record the start of a new execution attempt. Returns the assigned run id.
    #[cfg(test)]
    async fn start_task_run(&self, task_id: &str, agent_id: &str) -> crate::error::Result<String>;

    /// Finish a run started via `start_task_run`. No-op when `run_id` is empty.
    #[cfg(test)]
    async fn finish_task_run(
        &self,
        run_id: &str,
        status: TaskRunStatus,
        summary: Option<String>,
        error: Option<String>,
    ) -> crate::error::Result<()>;

    /// List all runs for a task, oldest first.
    async fn list_task_runs(&self, task_id: &str) -> crate::error::Result<Vec<CoordTaskRun>>;

    /// List recent runs before the supplied attempt, oldest first.
    async fn list_prior_task_runs(
        &self,
        attempt: &CoordTask,
    ) -> crate::error::Result<Vec<CoordTaskRun>>;

    /// Close `running` rows absent from `live_run_ids` as [`TaskRunStatus::Abandoned`].
    /// The dispatcher registers each claim before spawning its worker and removes
    /// it after settlement. The runs table also exposes orphaned attempts on
    /// tasks that are already terminal.
    ///
    /// Returns the number of rows closed.
    async fn abandon_orphaned_runs(&self, live_run_ids: &[String]) -> crate::error::Result<usize>;

    /// Write what a crash-interrupted attempt managed to produce onto its own
    /// run row.
    ///
    /// The row the crash left behind carries an `error` (the janitor's) and,
    /// until this existed, never a `summary` — so `build_recovery_section`'s
    /// "partial output (incomplete)" slot was empty for exactly the population
    /// it was built for, and the next attempt was told to "resume from where
    /// they left off; reuse work already done" while being shown nothing to
    /// resume from.
    ///
    /// Targets the most recent unfinished-or-janitor-closed row of `task_id`
    /// that has no summary yet: a completed attempt already wrote its own, and
    /// overwriting it would replace a deliverable with a fragment.
    ///
    /// Returns whether a row was stamped. `false` is an answer ("no crashed
    /// attempt was waiting for one"), not a failure.
    async fn stamp_abandoned_run_summary(
        &self,
        task: &CoordTask,
        summary: &str,
    ) -> crate::error::Result<bool>;

    // --- Comments ---
    // Free-text handoff notes attached to a task. Stored permanently (no
    // TTL) so they survive across retries and panel sessions.
    //
    // The read side FAILS CLOSED (`Err`), like the write side: "this task has
    // no comments" and "this backend cannot tell" must not look the same. A
    // default that answered `Ok(Vec::new())` let a backend that implements
    // only the task CRUD inherit it, and the dispatcher then built a handoff
    // prompt with no notes section — a silently cold start with no
    // diagnostic. (Only one implementor exists today — `SqliteCoordTaskStore`
    // — and it implements every method, so this is a contract for the next
    // backend, not a live bug.)

    async fn add_task_comment(
        &self,
        _task_id: &str,
        _author: &str,
        _body: &str,
    ) -> crate::error::Result<CoordTaskComment> {
        Err(crate::error::AlephError::ConfigError {
            message: "CoordTaskStore: add_task_comment not implemented".into(),
            suggestion: None,
        })
    }

    /// The comments attached to `task_id`, oldest first.
    ///
    /// Fails closed: a backend without comment support must say so rather
    /// than report "no comments".
    async fn list_task_comments(
        &self,
        _task_id: &str,
    ) -> crate::error::Result<Vec<CoordTaskComment>> {
        Err(crate::error::AlephError::ConfigError {
            message: "CoordTaskStore: list_task_comments not implemented".into(),
            suggestion: None,
        })
    }

    // --- Exit Journal (R3) ---
    // ClawTeam parity. The executing agent calls `upsert_task_journal`
    // when it finishes; reviewers read via `get_task_journal`. The write side
    // fails closed and so does the read side: "this task has no journal" and
    // "this backend cannot tell" must not look the same, or a backend that
    // implements only the task CRUD silently drops the recovery journal from
    // the handoff prompt (the trace API still works).

    async fn upsert_task_journal(
        &self,
        _input: NewTaskExitJournal,
    ) -> crate::error::Result<TaskExitJournal> {
        Err(crate::error::AlephError::ConfigError {
            message: "CoordTaskStore: upsert_task_journal not implemented".into(),
            suggestion: None,
        })
    }

    /// The exit journal of `task_id`, if it has one.
    ///
    /// Fails closed: `None` means "this task has no journal"; `Err` means
    /// "this backend cannot tell".
    async fn get_task_journal(
        &self,
        _task_id: &str,
    ) -> crate::error::Result<Option<TaskExitJournal>> {
        Err(crate::error::AlephError::ConfigError {
            message: "CoordTaskStore: get_task_journal not implemented".into(),
            suggestion: None,
        })
    }

    /// List journals for a team, newest first. Used by the panel's
    /// team-level replay overview ("which tasks have a journal?").
    ///
    /// Fails closed: a backend without journal support must say so rather
    /// than report "no journals".
    async fn list_team_journals(
        &self,
        _team_id: &str,
    ) -> crate::error::Result<Vec<TaskExitJournal>> {
        Err(crate::error::AlephError::ConfigError {
            message: "CoordTaskStore: list_team_journals not implemented".into(),
            suggestion: None,
        })
    }

    /// Hard-delete all tasks for a team and their child rows
    /// (runs/comments/journals/dependencies). Returns coord_tasks rows deleted.
    async fn delete_team_tasks(&self, team_id: &str) -> crate::error::Result<usize>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two metadata-patch boundaries cannot rewrite or clear the author.
    #[test]
    fn a_boundary_patch_cannot_rewrite_or_clear_the_task_author() {
        let key = crate::gateway::execution_engine::AUTHOR_USER_KEY;
        let existing = serde_json::json!({ key: "u-bob", "managed_by": "dispatcher" });
        let rewritten =
            merge_boundary_metadata_patch(&existing, serde_json::json!({ key: "u-admin" }));
        assert_eq!(rewritten[key], "u-bob");
        let cleared = merge_boundary_metadata_patch(&existing, serde_json::json!({ key: null }));
        assert_eq!(cleared[key], "u-bob");
        let other = merge_boundary_metadata_patch(&existing, serde_json::json!({ "note": "hi" }));
        assert_eq!(other["note"], "hi");
        assert_eq!(other[key], "u-bob");
    }

    /// I1: a scalar or array patch replaces the metadata wholesale — but not
    /// the pinned author. Before the fix it returned the scalar itself, which
    /// cleared the author in one call and let the next patcher adopt the task.
    #[test]
    fn a_non_object_boundary_patch_keeps_the_pinned_author() {
        let key = crate::gateway::execution_engine::AUTHOR_USER_KEY;
        let existing = serde_json::json!({ key: "u-bob", "managed_by": "dispatcher" });
        for patch in [serde_json::json!("x"), serde_json::json!(["a", 1])] {
            let merged = merge_boundary_metadata_patch(&existing, patch.clone());
            assert_eq!(
                merged,
                serde_json::json!({ key: "u-bob" }),
                "patch {patch} must replace every key except the author"
            );
        }
    }

    /// An authorless task patched by a person becomes that person's: the only
    /// other reading (the team owner's authority) is the two-step bypass
    /// "strip the author, re-add managed_by".
    #[tokio::test]
    async fn an_authorless_task_patched_by_a_person_is_stamped_with_that_person() {
        let key = crate::gateway::execution_engine::AUTHOR_USER_KEY;
        let merged = crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("u-bob")),
            async {
                merge_boundary_metadata_patch(
                    &serde_json::json!({ "note": "x" }),
                    serde_json::json!({ "managed_by": "dispatcher" }),
                )
            },
        )
        .await;
        assert_eq!(merged[key], "u-bob");
    }

    #[test]
    fn merge_metadata_patch_preserves_unmentioned_keys() {
        // The P0 this fn exists for: a partial patch must never wipe the
        // dispatcher control keys.
        let existing = serde_json::json!({
            "managed_by": "dispatcher",
            "max_retries": 2,
            "timeout_secs": 600,
        });
        let merged = merge_metadata_patch(&existing, serde_json::json!({ "note": "hi" }));
        assert_eq!(merged["managed_by"], "dispatcher");
        assert_eq!(merged["max_retries"], 2);
        assert_eq!(merged["timeout_secs"], 600);
        assert_eq!(merged["note"], "hi");
        // Immutable: the original is untouched.
        assert!(existing.get("note").is_none());
    }

    #[test]
    fn merge_metadata_patch_null_deletes_and_overwrite_wins() {
        let existing = serde_json::json!({ "a": 1, "b": 2 });
        let merged = merge_metadata_patch(
            &existing,
            serde_json::json!({ "a": serde_json::Value::Null, "b": 9 }),
        );
        assert!(merged.get("a").is_none(), "null deletes the key");
        assert_eq!(merged["b"], 9, "explicit value overwrites");
    }

    #[test]
    fn merge_metadata_patch_non_object_replaces_wholesale() {
        let existing = serde_json::json!({ "a": 1 });
        assert_eq!(
            merge_metadata_patch(&existing, serde_json::json!("scalar")),
            serde_json::json!("scalar")
        );
        // Non-object existing promotes to an object holding the patch keys.
        let merged = merge_metadata_patch(&serde_json::Value::Null, serde_json::json!({"k": 1}));
        assert_eq!(merged["k"], 1);
    }

    #[test]
    fn terminal_and_settled_predicates_partition_statuses() {
        use CoordTaskStatus as S;
        for s in [S::Completed, S::Failed, S::Cancelled, S::Skipped] {
            assert!(s.is_terminal(), "{s} terminal");
            assert!(s.is_settled(), "{s} settled");
        }
        assert!(!S::Unsatisfiable.is_terminal());
        assert!(S::Unsatisfiable.is_settled(), "structurally dead = settled");
        for s in [
            S::Pending,
            S::Blocked,
            S::InProgress,
            S::WaitingReview,
            S::Paused,
        ] {
            assert!(!s.is_terminal(), "{s} not terminal");
            assert!(!s.is_settled(), "{s} not settled");
        }
    }

    /// SSOT drift-guard for the dependency-resolution rule.
    ///
    /// "A `blocked_by` dep is satisfied iff its status ∈ {completed, skipped}"
    /// is expressed as [`CoordTaskStatus::satisfies_dependency`] AND hand-copied
    /// as raw SQL `status (NOT) IN ('completed', 'skipped')` in four store sites
    /// (`store/crud.rs` unresolved_parents, `store/deps.rs` get_newly_unblocked,
    /// `store/row_decode.rs` has_unresolved_deps and has_live_unresolved_deps).
    /// Its terminal-dead twin "{failed, cancelled} → Unsatisfiable" is copied as
    /// `IN ('failed', 'cancelled')` in four sites (`store/crud.rs` dead_parents,
    /// `store/deps.rs` get_newly_unblocked, `store/row_decode.rs` has_dead_deps
    /// and has_live_unresolved_deps).
    ///
    /// **Metadata-gated exception.** A task stamped
    /// [`acceptance::TOLERATE_FAILED_DEPS_METADATA_KEY`] opts out of the
    /// terminal-dead half only: a `failed`/`cancelled` dep stops blocking it and
    /// can never make it `Unsatisfiable`, while the satisfying set above is
    /// unchanged. The exception lives entirely in the three derivation sites
    /// (`row_decode::derive_status`, `crud::list_tasks`,
    /// `deps::get_newly_unblocked`) reading that stamp off the task's own
    /// metadata — deliberately NOT in
    /// [`CoordTaskStatus::satisfies_dependency`], because a failed producer
    /// still does not satisfy anything: the consumer merely decides to stop
    /// waiting. Keep it that way, or the classification below starts depending
    /// on who is asking.
    ///
    /// The inner **wildcard-free match** makes this compile-fail the moment a new
    /// `CoordTaskStatus` variant is added, forcing a conscious classification here
    /// — and the string-set assertions pin the exact `as_str()` literals the SQL
    /// depends on, so the enum can never silently drift from those SQL copies.
    /// If this test changes, update every SQL site named above in lockstep.
    #[test]
    fn dependency_resolution_rule_is_pinned_across_all_statuses() {
        use CoordTaskStatus::*;
        let all = [
            Pending,
            Blocked,
            InProgress,
            WaitingReview,
            Completed,
            Failed,
            Cancelled,
            Skipped,
            Paused,
            Unsatisfiable,
        ];

        for s in all {
            // Wildcard-free: a new variant must be classified explicitly.
            match s {
                Completed | Skipped => assert!(
                    s.satisfies_dependency(),
                    "{s} must satisfy deps (SQL IN 'completed','skipped')"
                ),
                Pending | Blocked | InProgress | WaitingReview | Failed | Cancelled | Paused
                | Unsatisfiable => assert!(
                    !s.satisfies_dependency(),
                    "{s} must NOT satisfy deps — would drift from the SQL literal"
                ),
            }
        }

        // Exact satisfying set, as the SQL `IN ('completed', 'skipped')` sees it.
        let satisfying: Vec<&str> = all
            .iter()
            .filter(|s| s.satisfies_dependency())
            .map(|s| s.as_str())
            .collect();
        assert_eq!(satisfying, ["completed", "skipped"]);

        // Exact terminal-dead set, as the SQL `IN ('failed', 'cancelled')` sees it.
        let dead: Vec<&str> = all
            .iter()
            .filter(|s| matches!(s, Failed | Cancelled))
            .map(|s| s.as_str())
            .collect();
        assert_eq!(dead, ["failed", "cancelled"]);
    }

    /// Drift-guard for the RPC/tool status-FILTER vocabulary: every variant's
    /// `as_str()` must round-trip through `from_filter_str` (the hand-rolled
    /// RPC matches used to silently drop `waiting_review`/`paused`/`skipped`
    /// and return the ENTIRE board as if filtered). Wildcard-free `all` list
    /// above compile-fails on a new variant, forcing it into the vocabulary.
    #[test]
    fn status_filter_vocabulary_covers_every_variant() {
        use CoordTaskStatus::*;
        let all = [
            Pending,
            Blocked,
            InProgress,
            WaitingReview,
            Completed,
            Failed,
            Cancelled,
            Skipped,
            Paused,
            Unsatisfiable,
        ];
        for s in all {
            assert_eq!(
                CoordTaskStatus::from_filter_str(s.as_str()),
                Some(s),
                "filter vocabulary must accept {s}"
            );
        }
        assert_eq!(CoordTaskStatus::from_filter_str("bogus"), None);
    }
}

pub(crate) mod capability;
