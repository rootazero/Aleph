//! `SessionEventStore` trait and `SQLite` schema for the session event log.
//!
//! Phase 1 Task 2 adds the backing table. Task 3 introduces the
//! `SessionEventStore` trait defined below. Task 4 adds `SqliteEventStore`,
//! the concrete rusqlite-backed implementation.
//!
//! # Schema
//!
//! Append-only `session_events` log; one row per event. Monotonic ordering per
//! session is enforced by the `(session_id, seq)` primary key. Secondary
//! indexes support the two main inspection queries:
//!
//! - replay/trim by turn: `(session_id, turn_id)`
//! - type-filtered scans (e.g. tool calls only): `(session_id, event_type)`
//!
//! See `docs/superpowers/specs/2026-04-18-session-service-actor-design.md` §7.
//!
//! # Payload envelope
//!
//! `payload_json` is the event's own serde object plus two keys the store
//! adds: `v`, the [`SESSION_EVENT_SCHEMA_VERSION`] the row was written under,
//! and `ignorable: true` on the rows [`crate::session::events::ignorable`]
//! says an older build may skip unread. [`encode_row`] is the one writer of
//! that envelope and [`decode_row`] the one reader: a row this build cannot
//! turn into a [`SessionEvent`] is a [`DecodedRow::Undecodable`] value, so it
//! refuses the session that holds it and no other. The envelope goes through
//! `serde_json::Value` (no `preserve_order` in this workspace), so a row's
//! keys are written in alphabetical order — `"at", …, "type", "v"` — where
//! the pre-envelope rows led with `"type"`; decoding is order-independent
//! and no SQL reads `payload_json` textually, so the two shapes coexist.
//!
//! # Async model
//!
//! Consistent with sibling stores in `src/teams/`, `src/gateway/`, etc. the
//! concrete `SqliteEventStore` wraps a `rusqlite::Connection` in
//! `Arc<tokio::sync::Mutex<_>>` rather than using `spawn_blocking`. All
//! `session_events` queries are short and use prepared statements, so the
//! mutex-hold time is bounded.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::capability::{CapabilitySlot, MissingSemantics, SlotStatus};
use aleph_protocol::{OutcomeRef, SessionOutcome};
use async_trait::async_trait;
use rusqlite::{params, Connection, OptionalExtension};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::context::compact::{
    commit::{
        rejected, tool_request_id, CommittedFolds, FoldAccess, FoldOutcome, FoldReceipt, FoldWrite,
        ToolFoldMetrics,
    },
    view::{HydratedSnapshot, ViewFold},
};
use crate::context::fabric::{AuthenticatedCaller, ContextMode, SessionContextPolicy};
use crate::error::AlephError;
use crate::extension::registry::PluginRegistry;
use crate::session::continuity::{self, Position, ScopeKey};
use crate::session::events::{
    durability_of, Durability, EventSeq, Retire, SessionEvent, SessionEventRecord, Timestamp,
    TurnId,
};
use crate::session::replay::{RecoveryCut, ReplayCandidate, ReplayContractLease, ReplayDispatch};
use crate::session::service::{SessionError, SessionId};
use crate::session::tool_execution::{
    self, ToolExecutionEvidence, ToolExecutionKey, ToolExecutionState,
};

mod activity;
pub(crate) use activity::standalone_abandonment;
mod observation;
pub use observation::{RunObservation, RunObservationCut};

/// Outcome of one conditional transition in the session journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolExecutionAppend {
    ReplayBlocked,
    Committed(EventSeq),
    AlreadyRecorded,
    Reconciled(EventSeq),
}

/// Live rows plus the identities whose physical execution facts were retired.
/// Retired payloads stay outside the recovery and transcript event streams.
#[derive(Default)]
pub struct RecoveryEvents {
    pub(crate) history_gap: bool,
    pub events: Vec<SessionEventRecord>,
    pub cut: Option<RecoveryCut>,
    pub(crate) retired_tool_executions: RetiredToolExecutions,
}

#[derive(Default)]
pub(crate) struct RetiredToolExecutions {
    calls: HashMap<TurnId, HashSet<String>>,
    turns: HashSet<TurnId>,
}

impl RetiredToolExecutions {
    #[cfg(test)]
    pub(crate) fn retire_for_test(&mut self, turn_id: TurnId, call_id: Option<&str>) {
        if let Some(call_id) = call_id {
            self.calls
                .entry(turn_id)
                .or_default()
                .insert(call_id.into());
        } else {
            self.turns.insert(turn_id);
        }
    }

    pub(crate) fn contains(&self, turn_id: TurnId, call_id: &str) -> bool {
        self.turns.contains(&turn_id)
            || self
                .calls
                .get(&turn_id)
                .is_some_and(|calls| calls.contains(call_id))
    }
}

/// A parent relation decoded from the durable log, including retired events.
#[derive(Debug, Clone)]
pub struct SubagentRelation {
    pub cursor: i64,
    pub parent: SessionId,
    pub child: SessionId,
    pub attribution: Option<crate::scope::ScopeAttribution>,
    pub created_at_ms: i64,
}

#[async_trait]
pub trait SessionEventStore: Send + Sync + 'static {
    fn recovery_store(&self) -> Option<&SqliteEventStore> {
        None
    }

    async fn committed_folds(&self, _access: &FoldAccess) -> Result<CommittedFolds, SessionError> {
        Err(rejected())
    }
    /// The store invalidates the token before committing a mode or epoch change.
    async fn context_policy_lease(
        &self,
        _caller: &AuthenticatedCaller,
    ) -> Result<(SessionContextPolicy, Arc<CancellationToken>), SessionError> {
        Err(SessionError::Storage(
            "context policy lease unavailable".into(),
        ))
    }

    async fn context_policy(
        &self,
        _caller: &AuthenticatedCaller,
    ) -> Result<SessionContextPolicy, SessionError> {
        Err(SessionError::Storage("context policy unavailable".into()))
    }

    async fn set_context_mode(
        &self,
        _caller: &AuthenticatedCaller,
        _mode: ContextMode,
    ) -> Result<SessionContextPolicy, SessionError> {
        Err(SessionError::Storage("context policy unavailable".into()))
    }

    /// Append `events` at consecutive seqs starting from `first_seq`, in ONE
    /// transaction, optionally retiring a range in that same transaction.
    ///
    /// This is the only write path: a multi-step durable operation either
    /// lands whole or not at all — manual `/compact` is its summary row, its
    /// checkpoint row and `Retire::Through { through: cut, live }` in one
    /// call; `chat.rewind` / `session.truncate` are `Retire::From(seq)` plus
    /// the `RunFinished` closer the cut would otherwise leave owed. Fails —
    /// with nothing written and nothing retired — if any `(session_id, seq)`
    /// already exists, and with [`SessionError::RetireSpanChanged`] if a
    /// `Retire::Through` retires any count other than its `live`. **Every
    /// implementer must enforce that count inside the transaction.** One that
    /// ignores `live` still compiles and still passes every test that does not
    /// race a clear, and silently brings back the race it exists to close: a
    /// summary of turns the user erased, at the head of every future prompt.
    /// `retire` runs BEFORE the inserts so the batch's own rows stay live.
    /// `durability` is a lower bound. Receipt events and retirements always require a barrier.
    /// Return [`SessionError::AppendOutcomeUnknown`] if the commit cannot be
    /// confirmed and the batch may already be durable. Other errors must
    /// mean the attempted batch did not land; callers may retry those errors.
    ///
    /// An empty `events` with no `retire` is refused: a "batch" that could do
    /// nothing would report success for nothing. An empty `events` WITH a
    /// `retire` is a retire-only batch and is legal.
    async fn append_batch(
        &self,
        session_id: &SessionId,
        first_seq: EventSeq,
        events: &[(SessionEvent, i64)],
        retire: Option<Retire>,
        durability: Durability,
    ) -> Result<(), SessionError>;

    /// A split closes the recovery bracket without ending the logical turn.
    async fn append_batch_with_effect(
        &self,
        session_id: &SessionId,
        first_seq: EventSeq,
        events: &[(SessionEvent, i64)],
        effect: Option<BatchEffect>,
        durability: Durability,
    ) -> Result<(), SessionError> {
        let retire = match effect {
            Some(BatchEffect::CommitFolds(_)) => return Err(rejected()),
            Some(BatchEffect::Answer(_)) => {
                base_stamp(events)?;
                None
            }
            Some(BatchEffect::SplitClose) => {
                return Err(SessionError::Storage(
                    "atomic split close unavailable".into(),
                ))
            }
            Some(BatchEffect::Retire(retire)) => Some(retire),
            None => None,
        };
        self.append_batch(session_id, first_seq, events, retire, durability)
            .await
    }

    /// Write a conditional admission or settlement at Barrier durability.
    async fn append_tool_execution(
        &self,
        _session_id: &SessionId,
        _event: &SessionEvent,
        _at: Timestamp,
    ) -> Result<ToolExecutionAppend, SessionError> {
        Err(tool_execution::refused(
            "store lacks a conditional execution writer",
        ))
    }

    async fn load_recovery_events(
        &self,
        session_id: &SessionId,
    ) -> Result<RecoveryEvents, SessionError> {
        Ok(RecoveryEvents {
            events: self.load_all_events(session_id).await?,
            ..RecoveryEvents::default()
        })
    }

    /// Answer an unresolved request, or defer while a replay lease is live.
    async fn append_tool_execution_repair(
        &self,
        session_id: &SessionId,
        _request_seq: EventSeq,
        _generation: Option<RetireGeneration>,
        expected: ToolExecutionState,
        event: &SessionEvent,
        at: Timestamp,
    ) -> Result<RepairWrite, SessionError> {
        if expected == ToolExecutionState::Legacy {
            let seq = self.load_head_seq(session_id).await?.saturating_add(1);
            self.append(session_id, seq, event, at).await?;
            return Ok(RepairWrite::Appended(seq));
        }
        Err(tool_execution::refused(
            "store lacks a conditional execution repair writer",
        ))
    }

    /// Single append = a batch of one. Kept for direct-store writers and tests.
    ///
    /// Fails if (`session_id`, seq) already exists.
    async fn append(
        &self,
        session_id: &SessionId,
        seq: EventSeq,
        event: &SessionEvent,
        created_at_ms: i64,
    ) -> Result<(), SessionError> {
        let one = [(event.clone(), created_at_ms)];
        self.append_batch(session_id, seq, &one, None, durability_of(event))
            .await
    }

    /// Load all events for a session, ordered by seq ascending.
    async fn load_all_events(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<SessionEventRecord>, SessionError>;

    /// Load events with seq in [from..to). Either bound may be None.
    async fn load_events_range(
        &self,
        session_id: &SessionId,
        from: Option<EventSeq>,
        to: Option<EventSeq>,
    ) -> Result<Vec<SessionEventRecord>, SessionError>;

    /// The receipt on the first persisted attachment user seed for this run.
    /// A qualifying marker/seed pair consumes the receipt even when later
    /// retired. Resolve against the durable prefix through `user_seq` so a
    /// retry cannot acquire it during projection repair or rebuild.
    async fn seed_source_run_id(
        &self,
        session_id: &SessionId,
        turn: uuid::Uuid,
        user_seq: EventSeq,
    ) -> Result<Option<String>, SessionError> {
        let mut markers = std::collections::HashMap::new();
        let mut claimed = std::collections::HashSet::new();
        for record in self.load_seed_receipt_events(session_id, user_seq).await? {
            match record.event {
                SessionEvent::SeedProvenance {
                    turn_id,
                    source_run_id,
                    ..
                } => {
                    markers.insert(turn_id, source_run_id.filter(|id| !id.is_empty()));
                }
                SessionEvent::UserMessage {
                    turn_id,
                    content,
                    synthetic: false,
                    ..
                } if !content.blocks.is_empty() => {
                    if let Some(Some(receipt)) = markers.get(&turn_id) {
                        if claimed.insert(receipt.clone())
                            && record.seq == user_seq
                            && turn_id == turn
                        {
                            return Ok(Some(receipt.clone()));
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(None)
    }

    /// Ordered durable marker and user events through `through` (inclusive),
    /// including retired rows. This receipt-only read does not project them.
    /// A store that cannot read retired rows must fail the lookup instead of
    /// using the live prefix, which could assign the receipt to a retry.
    #[doc(hidden)]
    async fn load_seed_receipt_events(
        &self,
        _session_id: &SessionId,
        _through: EventSeq,
    ) -> Result<Vec<SessionEventRecord>, SessionError> {
        Err(SessionError::Storage(
            "durable seed receipt events are unavailable in this store".into(),
        ))
    }

    /// Read the run marker window and its position from a single session cut.
    async fn read_run_observation(
        &self,
        _session_id: &SessionId,
        _after: Option<RunObservationCut>,
    ) -> Result<RunObservation, SessionError> {
        Ok(RunObservation::ResyncRequired)
    }

    /// Discover and read a fold under a single session-scoped read snapshot.
    /// The synchronous visitor cannot outlive the snapshot or await while it
    /// holds the connection. An unsupported store must not masquerade as an
    /// empty history.
    #[doc(hidden)]
    async fn with_fold_recovery(
        &self,
        _session_id: &SessionId,
        _read: &mut FoldRecoveryReader<'_>,
    ) -> Result<(), SessionError> {
        Err(SessionError::Storage(
            "fold recovery is unavailable in this store".into(),
        ))
    }

    /// Return the highest seq stored for this session, or 0 if none.
    ///
    /// Counts retired events too: seq is an allocation counter, and reusing a
    /// retired seq would collide with its still-present row on the
    /// `(session_id, seq)` primary key.
    async fn load_head_seq(&self, session_id: &SessionId) -> Result<EventSeq, SessionError>;

    /// Newest live messages and run markers first, in one consistent routing window.
    /// Stores without a bounded read omit this optional routing context.
    async fn recent_routing_events(
        &self,
        _id: &SessionId,
        _limit: u32,
    ) -> Result<Vec<SessionEventRecord>, SessionError> {
        Ok(Vec::new())
    }

    /// Optional hint for a new turn. Never load a full transcript just to obtain it.
    async fn last_run_envelope(
        &self,
        _id: &SessionId,
    ) -> Result<Option<crate::session::events::RunEnvelopeSnapshot>, SessionError> {
        Ok(None)
    }

    /// Retire every event with `seq >= from_seq`, removing it from the live
    /// conversation, as a transaction of its own. Returns how many events this
    /// call newly retired.
    ///
    /// The standalone retire: `chat.clear` / `sessions.reset` /
    /// `sessions.delete` (`retire_live_events`) come through here because they
    /// retire from 1 and append nothing. A retire that must land WITH new rows
    /// (`chat.rewind` / `session.truncate` and their `RunFinished` closer,
    /// manual `/compact` and its summary) is not a second call after
    /// [`append_batch`] — it is the `retire` argument OF that batch
    /// ([`Retire::From`] / [`Retire::Through`]); the head-side `Through` has no
    /// standalone method at all. Same SQL either way (`retire_in_txn`).
    ///
    /// Soft delete: the rows survive, so the append-only log stays intact and
    /// seq allocation is unaffected. All readers of the live conversation
    /// (`load_all_events`, `load_events_range`, `load_rows`,
    /// `load_run_markers`, `search_events`) skip retired events, so the model
    /// stops replaying them.
    /// The BM25 mirror rows for the range are deleted too — see
    /// [`Retire::From`] for why the two sides differ.
    ///
    /// Idempotent: already-retired events keep their original retirement
    /// timestamp and are not counted again.
    ///
    /// [`append_batch`]: SessionEventStore::append_batch
    /// [`Retire::From`]: crate::session::events::Retire::From
    /// [`Retire::Through`]: crate::session::events::Retire::Through
    async fn retire_from(
        &self,
        session_id: &SessionId,
        from_seq: EventSeq,
    ) -> Result<usize, SessionError>;

    /// True when the event at `seq` exists and has been retired.
    ///
    /// The `messages` projection is drained asynchronously, so an event can be
    /// retired while it still sits in the projector's queue. The projector
    /// re-checks here at WRITE time; without it a `clear` silently un-clears
    /// itself in the transcript milliseconds later.
    ///
    /// Default `Ok(false)` — a store with no soft delete has nothing to hide.
    async fn is_retired(
        &self,
        session_id: &SessionId,
        seq: EventSeq,
    ) -> Result<bool, SessionError> {
        let _ = (session_id, seq);
        Ok(false)
    }

    /// This session's RETIRED `RunStarted` / `AssistantRunMeta` rows —
    /// `seq` and kind only, in `seq` order.
    ///
    /// The one reader that looks past `retired_at`, and it exposes nothing
    /// the live conversation would replay: a retired row is a fact about the
    /// past, and the fact the whole-session heal needs is "did this run's
    /// meta ever land?". A `chat.rewind` / `session.truncate` / `/undo` whose
    /// cut falls inside a finished, already-billed run retires the run's meta
    /// and closes the run again with a `Cancelled` closer; read from live rows
    /// alone that run is finished-without-meta, and the heal would synthesize
    /// a stamp and bill the surviving tokens a second time
    /// (`session_projector::collect_run_spans` consumes this to see the meta
    /// where it landed). Kinds come from the `event_type` column, never the
    /// payload, so a retired row this build cannot decode (the doctor's
    /// `retire_record` exit) cannot refuse the read.
    ///
    /// Default `Ok(vec![])`, for the same reason as [`is_retired`](Self::is_retired):
    /// a store with no soft delete has retired nothing. A store that DOES
    /// soft-delete must override it, or its heal reads every rewound run as
    /// never billed.
    async fn load_retired_run_anchors(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<RetiredRunAnchor>, SessionError> {
        let _ = session_id;
        Ok(Vec::new())
    }

    /// Page authentic parent relations. A child filter uses the relation index;
    /// boot scans use the rowid cursor. Unsupported stores must refuse recovery.
    async fn load_subagent_relations(
        &self,
        _child: Option<&SessionId>,
        _after: i64,
        _limit: usize,
    ) -> Result<Vec<SubagentRelation>, SessionError> {
        Err(SessionError::Storage(
            "subagent relation scan unsupported".into(),
        ))
    }

    /// Cross-session scan for resume detection. Returns, per session, that
    /// session's run-marker events — the `MARKER_EVENT_TYPES` set, which is
    /// pinned equal to the reducer's `is_marker` — in `seq` order.
    /// Sessions with no run markers are omitted. Served by the existing
    /// `(session_id, event_type)` index.
    ///
    /// Decoded per session: a marker row this build cannot read makes THAT
    /// session's slice `Err` ([`MarkerSlice`]) and leaves every other
    /// session's slice whole. The outer `Err` is the query itself failing.
    async fn load_run_markers(&self) -> Result<Vec<(SessionId, MarkerSlice)>, SessionError>;

    /// Project only the authorized marker slices supplied by the caller.
    async fn unread_outcomes(
        &self,
        _user: &str,
        _markers: &HashMap<String, MarkerSlice>,
    ) -> Result<HashMap<String, SessionOutcome>, SessionError> {
        Err(SessionError::Storage("session outcomes unavailable".into()))
    }

    async fn unread_outcome(
        &self,
        _user: &str,
        _key: &str,
    ) -> Result<Option<SessionOutcome>, SessionError> {
        Err(SessionError::Storage("session outcomes unavailable".into()))
    }

    /// True only for a newly committed receipt matching the current result.
    async fn acknowledge_outcome(
        &self,
        _user: &str,
        _key: &str,
        _result: &OutcomeRef,
    ) -> Result<bool, SessionError> {
        Err(SessionError::Storage("session receipts unavailable".into()))
    }

    /// Every live row of one session, decoded one at a time, in `seq` order.
    ///
    /// The doctor's read: a row this build cannot decode is a
    /// [`DecodedRow::Undecodable`] VALUE here, not the read's failure, so the
    /// rows around it can still be named and the bad one retired
    /// ([`retire_record`](Self::retire_record)). The model-facing readers
    /// (`load_all_events`, `load_events_range`) fold the same rows strictly
    /// and refuse the session instead.
    ///
    /// Default is a refusal: a store that cannot expose its rows must say so
    /// rather than answer "no rows".
    async fn load_rows(&self, session_id: &SessionId) -> Result<Vec<DecodedRow>, SessionError> {
        let _ = session_id;
        Err(SessionError::Storage(
            "this event store cannot expose raw rows".into(),
        ))
    }

    /// Retire exactly the row at `seq` — the doctor's `fix=true` exit for an
    /// undecodable record. Soft delete like [`retire_from`](Self::retire_from):
    /// the row survives, seq allocation is unaffected, every live-conversation
    /// reader skips it from now on. Remove its BM25 witness as well so a
    /// later fold cannot accidentally authorize this retirement.
    ///
    /// `Ok(true)` when this call retired it; `Ok(false)` when it was already
    /// retired or no such row exists — idempotent, and the two cases are
    /// deliberately one answer: the caller has just read the row it names.
    ///
    /// Default is a refusal, for the same reason as [`load_rows`](Self::load_rows).
    async fn retire_record(
        &self,
        session_id: &SessionId,
        seq: EventSeq,
    ) -> Result<bool, SessionError> {
        let _ = (session_id, seq);
        Err(SessionError::Storage(
            "this event store cannot retire a single record".into(),
        ))
    }

    /// BM25 search over this session's content-bearing events (messages, tool
    /// calls / results / errors). Returns up to `limit` hits, most relevant
    /// first.
    ///
    /// This is the session-continuity counterpart to `ctx_search`: after
    /// compaction evicts old turns from the context window, the events survive
    /// on disk and stay queryable here, so the model can recover "where it
    /// left off" by retrieving only the relevant slices instead of
    /// re-importing the whole history.
    ///
    /// The default returns no hits, so mock / alternative stores remain valid
    /// without implementing search.
    async fn search_events(
        &self,
        session_id: &SessionId,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SessionEventHit>, SessionError> {
        let _ = (session_id, query, limit);
        Ok(Vec::new())
    }

    /// Reserve the only replay attempt for an exact admitted dispatch.
    async fn claim_replay_call(
        &self,
        _session_id: &SessionId,
        _candidate: &ReplayCandidate,
    ) -> Result<ReplayClaimResult, SessionError> {
        Err(SessionError::Storage(
            "this event store cannot claim replay calls".into(),
        ))
    }

    /// Record a verified receipt for the original attempt without entering a handler.
    async fn confirm_replay_effect(
        &self,
        _session: &SessionId,
        _candidate: &ReplayCandidate,
        _contract: &dyn ReplayContractLease,
    ) -> Result<ToolExecutionAppend, SessionError> {
        Err(tool_execution::refused(
            "conditional receipt writer unavailable",
        ))
    }

    /// Refresh the lease and durable dispatch proof at the handler boundary.
    async fn validates_replay_claim(&self, _claim: &ReplayClaim) -> Result<bool, SessionError> {
        Ok(false)
    }

    /// Append the scoped response and close the claim in a single transaction.
    async fn commit_replay_outcome(
        &self,
        _claim: &ReplayClaim,
        _event: &SessionEvent,
    ) -> Result<ReplayOutcomeResult, SessionError> {
        Err(SessionError::Storage(
            "this event store cannot commit replay outcomes".into(),
        ))
    }

    /// Read back the durable post-guardrail input a call actually ran with
    /// (§4.3). Fail-closed: `None` when the call has zero markers (unknown —
    /// never written, so the call is not replay eligible) or two-or-more
    /// (ambiguous — it was dispatched and marked more than once, so its true
    /// input is unknowable). `Some` only for exactly one marker.
    async fn load_tool_call_effective_input(
        &self,
        session_id: &SessionId,
        call_id: &str,
    ) -> Result<Option<EffectiveInputRecord>, SessionError> {
        let _ = (session_id, call_id);
        Err(SessionError::Storage(
            "this event store cannot read effective inputs".into(),
        ))
    }

    /// Committed presentation data. Unproved or ambiguous run/call pairs
    /// are omitted; a present key with `None` has no usable body.
    async fn load_tool_presentations(
        &self,
        session_id: &SessionId,
        addresses: &[(String, String)],
        max_bytes: usize,
    ) -> Result<ToolPresentations, SessionError> {
        let _ = (session_id, addresses, max_bytes);
        Err(SessionError::Storage(
            "this event store cannot read bounded tool presentations".into(),
        ))
    }

    /// Read one result with a proved run/call address. Persistent blobs are
    /// keyed by session and call, so a reused call ID is ambiguous here.
    async fn load_run_tool_output(
        &self,
        session_id: &SessionId,
        run_id: &str,
        call_id: &str,
    ) -> Result<Option<serde_json::Value>, SessionError> {
        let _ = (session_id, run_id, call_id);
        Err(SessionError::Storage(
            "this event store cannot read addressed tool output".into(),
        ))
    }

    /// Clear the lease after a refused invocation, retaining the spent budget.
    async fn release_replay_claim(&self, _claim: &ReplayClaim) -> Result<(), SessionError> {
        Err(SessionError::Storage(
            "this event store cannot release replay claims".into(),
        ))
    }
}

/// Monotonic, session-level counter bumped on every retire/rewind. A replay
/// claim carries the generation its caller read; a mismatch means a retire
/// landed between the read and the claim — including a high-seq retire that
/// `load_head_seq` cannot see, because soft delete keeps the retired row's
/// `MAX(seq)` in place.
pub type RetireGeneration = u64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HistoryPin {
    // A later append cannot change a stamped answer.
    Retirement(RetireGeneration),
    // A later delivery can invalidate the uniqueness of tool evidence.
    Recovery(RecoveryCut),
}

pub type ToolPresentations = HashMap<(String, String), StoredToolPresentation>;

pub enum StoredToolPresentation {
    Absent,
    Present(aleph_protocol::Presentation),
    Unavailable,
}

// A result must follow a live opener with no intervening run boundary.
// Inspect retired boundaries too: filtering them first could assign a
// surviving result to the preceding run after rewind.
const TOOL_RESULT_RUN: &str = r#"(
    SELECT CASE WHEN boundary.event_type = 'run_started' AND boundary.retired_at IS NULL
                THEN json_extract(boundary.payload_json, '$.run_id') END
    FROM session_events AS boundary
    WHERE boundary.session_id = result.session_id AND boundary.seq < result.seq
          AND boundary.event_type IN ('run_started', 'run_finished')
    ORDER BY boundary.seq DESC LIMIT 1
)"#;

/// Default/test floor for a replay claim's lease, in unix ms. The claim API
/// takes the caller's `lease_ms`, so this constant is the fallback for tests
/// and the enforced lower bound for every caller: the store rejects any
/// `lease_ms` below it. It must never be shorter than the project's default
/// Tool budget (300s) or a normal long call could be fence-taken-over
/// mid-flight. A caller may pass a longer lease; a crashed worker's claim
/// still expires at the caller-supplied deadline rather than wedging the
/// call forever.
pub const REPLAY_LEASE_TTL_MS: i64 = 300_000;

/// `state` column values for `session_replay_cursors`.
const REPLAY_STATE_ACTIVE: &str = "active";
const REPLAY_STATE_ANSWERED: &str = "answered";
const REPLAY_STATE_RELEASED: &str = "released";

/// The durable post-guardrail input a call actually ran with (§4.3), read back
/// from exactly one [`SessionEvent::ToolCallEffectiveInput`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveInputRecord {
    pub turn_id: TurnId,
    pub input: serde_json::Value,
    pub at: Timestamp,
}

/// A store-issued capability for a single process-local invocation.
/// The reservation remains spent if this value is dropped or lost on crash.
pub struct ReplayClaim {
    session_id: SessionId,
    candidate: ReplayCandidate,
    token: String,
    invocation_taken: bool,
    pub(crate) effect_valid_until_ms: Option<Timestamp>,
}

impl ReplayClaim {
    /// Idempotency gates handler entry only. An admitted result still belongs to its live claim.
    pub(crate) fn effect_allows_entry(&self) -> bool {
        self.effect_valid_until_ms
            .is_none_or(|until| crate::session::events::now_ms() < until)
    }

    pub(crate) fn take_invocation(
        &mut self,
        session: &SessionId,
        candidate: &ReplayCandidate,
    ) -> bool {
        if self.invocation_taken || &self.session_id != session || &self.candidate != candidate {
            return false;
        }
        self.invocation_taken = true;
        true
    }
}

pub enum ReplayClaimResult {
    Claimed(Box<ReplayClaim>),
    StaleCut,
    Ineligible,
    LeaseHeld,
    Spent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayOutcomeResult {
    Committed { seq: EventSeq },
    ClaimLost,
}

#[derive(Debug, Clone)]
pub enum RepairWrite {
    Appended(EventSeq),
    /// Exact rows to publish, including the settlement if it was missing.
    RecoveredFold(Vec<SessionEventRecord>),
    AlreadyAnswered,
    Deferred,
}

/// Inclusive bounds checked once against SQLite's signed sequence domain.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct FoldRestoreSpan {
    start: i64,
    end: i64,
}

impl FoldRestoreSpan {
    pub(crate) fn new(start: EventSeq, end: EventSeq) -> Option<Self> {
        if start > end {
            return None;
        }
        Some(Self {
            start: start.try_into().ok()?,
            end: end.try_into().ok()?,
        })
    }
}

#[doc(hidden)]
pub enum FoldSpanStatus {
    Readable,
    Empty,
    Denied,
}

#[doc(hidden)]
pub type FoldRecoveryReader<'a> =
    dyn FnMut(&dyn FoldRecoverySnapshot) -> Result<(), SessionError> + Send + 'a;

/// The fold reader exposes metadata and already-authorized rows only.
#[doc(hidden)]
pub trait FoldRecoverySnapshot {
    /// A candidate revision is not a receipt. Recovery must still verify the
    /// source and authorization inside the committed-fold read transaction.
    fn fold_revision(&self, _epoch: u64) -> Result<Option<super::RawRevision>, SessionError> {
        Ok(Some(self.raw_snapshot()?.revision))
    }
    fn raw_snapshot(&self) -> Result<super::RawSnapshot, SessionError> {
        Err(SessionError::Storage("raw replay unavailable".into()))
    }
    fn fold_events(&self) -> Result<Vec<SessionEvent>, SessionError>;

    fn visit_verified_span(
        &self,
        span: FoldRestoreSpan,
        visit: &mut dyn FnMut(SessionEventRecord) -> std::ops::ControlFlow<()>,
    ) -> Result<FoldSpanStatus, SessionError>;
}

/// Through-retirement removes tracking markers from normal replay. Recover
/// only child identity evidence, never retired execution inputs or results.
fn include_retired_children(
    snapshot: &dyn FoldRecoverySnapshot,
    raw: &super::RawSnapshot,
    live: &mut Vec<SessionEventRecord>,
) -> Result<(), SessionError> {
    let folds =
        crate::context::compact::folds::list_folds(&raw.revision.branch, &snapshot.fold_events()?);
    let mut seen = live
        .iter()
        .map(|row| row.seq)
        .collect::<std::collections::HashSet<_>>();
    for fold in folds {
        // A hard retirement can erase the tail or all of a legacy fold.
        // Validate the whole surviving prefix, including its child markers.
        let end = raw.events.partition_point(|row| row.seq <= fold.to_seq);
        let Some(last) = raw.events[..end].last().filter(|r| r.seq >= fold.from_seq) else {
            continue;
        };
        // The journal writes a tracking marker immediately after its request.
        // It is absent from raw.events even when the request survives erasure.
        let needs_successor =
            matches!(last.event, SessionEvent::ToolCallRequested { .. }) && last.seq < fold.to_seq;
        let through = last.seq + u64::from(needs_successor);
        let span = FoldRestoreSpan::new(fold.from_seq, through).ok_or(SessionError::FoldChanged)?;
        let status = snapshot.visit_verified_span(span, &mut |mut row| {
            if let SessionEvent::ToolExecutionTracked {
                parent: Some(_),
                operation_owner_user_id,
                ..
            } = &mut row.event
            {
                if seen.insert(row.seq) {
                    *operation_owner_user_id = None;
                    live.push(row);
                }
            }
            std::ops::ControlFlow::Continue(())
        })?;
        if !matches!(status, FoldSpanStatus::Readable) {
            return Err(SessionError::FoldChanged);
        }
    }
    Ok(())
}

/// Private projection facts only. Keep control-flow replay on the live journal.
pub(crate) async fn projection_events(
    store: &dyn SessionEventStore,
    id: &SessionId,
    revision: &super::RawRevision,
) -> Result<Vec<SessionEventRecord>, SessionError> {
    if revision.branch != id.to_key_string() {
        return Err(SessionError::FoldChanged);
    }
    let mut live = store.load_events_range(id, None, None).await?;
    let mut verified = false;
    store
        .with_fold_recovery(id, &mut |snapshot| {
            let raw = snapshot.raw_snapshot()?;
            if raw.revision != *revision {
                return Err(SessionError::FoldChanged);
            }
            include_retired_children(snapshot, &raw, &mut live)?;
            verified = true;
            Ok(())
        })
        .await?;
    if !verified {
        return Err(SessionError::FoldChanged);
    }
    Ok(live)
}

/// One BM25 hit from [`SessionEventStore::search_events`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEventHit {
    /// Sequence number of the matching event within its session.
    pub seq: EventSeq,
    /// Stable event-type tag (e.g. `tool_result`, `user_message`).
    pub event_type: String,
    /// Wall-clock the event was recorded (unix ms).
    pub created_at_ms: i64,
    /// Excerpt of the event body around the match.
    pub snippet: String,
}

/// Create the `session_events` table and its indexes if missing.
///
/// Idempotent — safe to call on every DB open. Uses a savepoint so partial
/// failure leaves the database untouched. Mirrors the pattern used by the
/// other `migrate_add_*` functions in `src/resilience/database/migration.rs`.
pub fn migrate_add_session_events(conn: &Connection) -> Result<(), AlephError> {
    conn.execute_batch("SAVEPOINT migration_session_events")
        .map_err(|e| {
            AlephError::config(format!("Failed to begin session_events migration: {e}"))
        })?;

    let result = conn
        .execute_batch(
            r#"
        CREATE TABLE IF NOT EXISTS session_view_folds (
            session_id TEXT NOT NULL, epoch INTEGER NOT NULL, request_id TEXT NOT NULL,
            input_digest TEXT NOT NULL, seq INTEGER NOT NULL, reference TEXT NOT NULL,
            policy_key TEXT NOT NULL, payload TEXT,
            PRIMARY KEY (session_id,epoch,request_id), UNIQUE(session_id,seq)
        );
        CREATE TABLE IF NOT EXISTS session_context_policy (
            session_id TEXT PRIMARY KEY NOT NULL,
            mode TEXT NOT NULL,
            version INTEGER NOT NULL CHECK (version > 0),
            session_epoch INTEGER NOT NULL CHECK (session_epoch >= 0)
        );
        CREATE TABLE IF NOT EXISTS session_events (
            session_id   TEXT    NOT NULL,
            seq          INTEGER NOT NULL,
            turn_id      TEXT,
            event_type   TEXT    NOT NULL,
            payload_json TEXT    NOT NULL,
            created_at   INTEGER NOT NULL,
            retired_at   INTEGER,
            PRIMARY KEY (session_id, seq)
        );

        CREATE INDEX IF NOT EXISTS idx_session_events_session_turn
            ON session_events(session_id, turn_id);

        CREATE INDEX IF NOT EXISTS idx_session_events_session_type
            ON session_events(session_id, event_type);

        CREATE INDEX IF NOT EXISTS idx_session_admitted_capability
            ON session_events(session_id, json_extract(payload_json,'$.attempt.target.name'))
            WHERE event_type = 'tool_execution_admitted';

        CREATE INDEX IF NOT EXISTS idx_session_attempt_settlement
            ON session_events(session_id, turn_id, json_extract(payload_json,'$.attempt_id'),
                json_extract(payload_json,'$.key.call_id'), json_extract(payload_json,'$.settlement'), seq)
            WHERE event_type = 'tool_execution_settled' AND json_valid(payload_json);

        CREATE INDEX IF NOT EXISTS idx_session_result_delivery
            ON session_events(session_id, turn_id, json_extract(payload_json,'$.call_id'), seq)
            WHERE event_type = 'tool_result' AND json_valid(payload_json);

        CREATE INDEX IF NOT EXISTS idx_session_events_subagent_child
            ON session_events(COALESCE(json_extract(payload_json, '$.child_id.ephemeral_id'),
                json_extract(payload_json, '$.child_id.subagent_id')))
            WHERE event_type = 'subagent_spawned';

        CREATE TABLE IF NOT EXISTS session_replay_cursors (
            session_id      TEXT    NOT NULL,
            call_id         TEXT    NOT NULL,
            attempts        INTEGER NOT NULL,
            state           TEXT    NOT NULL,
            claim_token     TEXT    NOT NULL,
            lease_until     INTEGER NOT NULL,
            claim_generation INTEGER NOT NULL,
            PRIMARY KEY (session_id, call_id)
        );

        CREATE TRIGGER IF NOT EXISTS session_view_folds_delete AFTER DELETE ON session_events
        BEGIN
            DELETE FROM session_view_folds WHERE session_id=OLD.session_id;
        END;
        CREATE TABLE IF NOT EXISTS session_raw_resets (
            session_id TEXT PRIMARY KEY NOT NULL,
            through_seq INTEGER NOT NULL CHECK (through_seq >= 0)
        );
        CREATE TRIGGER IF NOT EXISTS session_raw_reset_delete AFTER DELETE ON session_events
        BEGIN
            DELETE FROM session_raw_resets WHERE session_id=OLD.session_id AND through_seq=OLD.seq;
        END;
        CREATE TABLE IF NOT EXISTS session_retire_generations (
            session_id TEXT    NOT NULL,
            generation INTEGER NOT NULL,
            PRIMARY KEY (session_id)
        );
        "#,
        )
        .and_then(|()| add_retired_at_column(conn))
        .and_then(|()| migrate_replay_cursor_dispatches(conn))
        .and_then(|()| activity::migrate(conn))
        .and_then(|()| continuity::migrate(conn))
        .and_then(|()| {
            conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_session_events_live_run_boundary
                 ON session_events(session_id, seq)
                 WHERE retired_at IS NULL AND event_type IN ('run_started', 'run_finished');
                 CREATE INDEX IF NOT EXISTS idx_session_events_live_message
                 ON session_events(session_id, seq)
                 WHERE retired_at IS NULL AND event_type IN ('user_message', 'assistant_message');
                 CREATE INDEX IF NOT EXISTS idx_replay_cursor_active
                 ON session_replay_cursors(session_id, claim_generation, lease_until)
                 WHERE state = 'active';
                 CREATE INDEX IF NOT EXISTS idx_replay_cursor_call
                 ON session_replay_cursors(session_id, turn_id, call_id)
                 WHERE request_seq > 0;",
            )
        });

    if let Err(e) = result {
        let _ = conn.execute_batch(
            "ROLLBACK TO migration_session_events; RELEASE migration_session_events;",
        );
        return Err(AlephError::config(format!(
            "Failed to create session_events table: {e}"
        )));
    }

    conn.execute_batch("RELEASE migration_session_events")
        .map_err(|e| {
            AlephError::config(format!("Failed to commit session_events migration: {e}"))
        })?;

    Ok(())
}

/// Add the `retired_at` soft-delete column to a pre-existing `session_events`
/// table. `NULL` = live; a unix-ms stamp = retired (see
/// [`SessionEventStore::retire_from`]).
///
/// `SQLite` has no `ADD COLUMN IF NOT EXISTS`, so probe `pragma_table_info`
/// first — a DB created by the current `CREATE TABLE` above already has it.
fn add_retired_at_column(conn: &Connection) -> Result<(), rusqlite::Error> {
    let exists: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('session_events') WHERE name = 'retired_at'",
        [],
        |row| row.get(0),
    )?;
    if exists {
        return Ok(());
    }
    conn.execute_batch("ALTER TABLE session_events ADD COLUMN retired_at INTEGER")
}

/// Old cursors do not identify a request. Keep their lease and spent budget
/// for requests that already existed when the schema was migrated.
fn migrate_replay_cursor_dispatches(conn: &Connection) -> Result<(), rusqlite::Error> {
    let migrated: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('session_replay_cursors') WHERE name = 'request_seq'",
        [],
        |row| row.get(0),
    )?;
    if migrated {
        return Ok(());
    }
    add_replay_cursor_columns(conn)?;
    conn.execute_batch(
        "ALTER TABLE session_replay_cursors RENAME TO session_replay_cursors_legacy;
         CREATE TABLE session_replay_cursors (
             session_id TEXT NOT NULL,
             request_seq INTEGER NOT NULL,
             turn_id TEXT,
             call_id TEXT NOT NULL,
             attempts INTEGER NOT NULL,
             state TEXT NOT NULL,
             claim_token TEXT NOT NULL,
             lease_until INTEGER NOT NULL,
             claim_generation INTEGER NOT NULL,
             legacy_through_seq INTEGER,
             CHECK ((request_seq = 0 AND turn_id IS NULL AND legacy_through_seq IS NOT NULL)
                 OR (request_seq > 0 AND turn_id IS NOT NULL AND legacy_through_seq IS NULL))
         );
         CREATE UNIQUE INDEX idx_replay_cursor_dispatch
             ON session_replay_cursors(session_id, request_seq) WHERE request_seq > 0;
         CREATE UNIQUE INDEX idx_replay_cursor_legacy
             ON session_replay_cursors(session_id, call_id) WHERE request_seq = 0;
         INSERT INTO session_replay_cursors (
             session_id, request_seq, call_id, attempts, state, claim_token,
             lease_until, claim_generation, legacy_through_seq
         ) SELECT legacy.session_id, 0, legacy.call_id, legacy.attempts, legacy.state,
                  legacy.claim_token, legacy.lease_until, legacy.claim_generation,
                  COALESCE((SELECT MAX(seq) FROM session_events WHERE session_id = legacy.session_id), 0)
           FROM session_replay_cursors_legacy AS legacy;
         DROP TABLE session_replay_cursors_legacy;",
    )
}

/// Add fields missing in cursor tables that predate leases.
fn add_replay_cursor_columns(conn: &Connection) -> Result<(), rusqlite::Error> {
    for (name, ddl) in [
        (
            "state",
            "ALTER TABLE session_replay_cursors ADD COLUMN state TEXT NOT NULL DEFAULT 'active'",
        ),
        (
            "lease_until",
            "ALTER TABLE session_replay_cursors ADD COLUMN lease_until INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "claim_generation",
            "ALTER TABLE session_replay_cursors ADD COLUMN claim_generation INTEGER NOT NULL DEFAULT 0",
        ),
    ] {
        let exists: bool = conn.query_row(
            "SELECT COUNT(*) > 0 FROM pragma_table_info('session_replay_cursors') WHERE name = ?1",
            [name],
            |row| row.get(0),
        )?;
        if !exists {
            conn.execute_batch(ddl)?;
        }
    }
    Ok(())
}

/// Create the `session_events_fts` FTS5 mirror table if missing.
///
/// This is the BM25-searchable companion to `session_events`: every
/// content-bearing event is mirrored here on append (see
/// [`SessionEventStore::append_batch`]) so that, after compaction evicts old turns
/// from the context window, the model can retrieve the relevant slices via the
/// `session_search` tool instead of re-importing the whole history.
///
/// Idempotent. Requires `SQLite` built with FTS5, which `rusqlite`'s `bundled`
/// feature provides — the same prerequisite already relied on by
/// [`crate::context::retrieval::ContentIndex`], so no new dependency. The body
/// is the only indexed column; the rest are `UNINDEXED` storage used for
/// session filtering and result shaping.
pub fn migrate_add_session_events_fts(conn: &Connection) -> Result<(), AlephError> {
    conn.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS session_events_fts USING fts5(
             body,
             session_id UNINDEXED,
             seq UNINDEXED,
             event_type UNINDEXED,
             created_at UNINDEXED,
             tokenize = 'porter unicode61'
         );",
    )
    .map_err(|e| AlephError::config(format!("Failed to create session_events_fts table: {e}")))
}

// ---------------------------------------------------------------------------
// SqliteEventStore — rusqlite-backed `SessionEventStore`
// ---------------------------------------------------------------------------

/// rusqlite-backed `SessionEventStore`.
///
/// Holds a single `Connection` under `Arc<tokio::sync::Mutex<_>>`; this matches
/// the async-sqlite pattern used elsewhere in the codebase (`teams::sessions`,
/// `gateway::session_manager`, `resilience::database::state_database`).
pub struct SqliteEventStore {
    pub(crate) subagents_instance: std::sync::OnceLock<uuid::Uuid>,
    #[cfg(unix)]
    pub(crate) recovery_wake: std::sync::OnceLock<continuity::catchup::Wake>,
    conn: Arc<Mutex<Connection>>,
    // Access only while holding conn. Active readers share the revocation token.
    policy_leases:
        std::sync::Mutex<std::collections::HashMap<String, std::sync::Weak<CancellationToken>>>,
    #[cfg(test)]
    policy_read_pause:
        std::sync::Mutex<Option<(usize, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
}

pub struct AnswerWrite {
    stamp: super::service::AnswerStamp,
    included: std::sync::OnceLock<()>,
}

fn base_stamp(events: &[(SessionEvent, i64)]) -> Result<&str, SessionError> {
    match events {
        [(
            SessionEvent::AssistantRunMeta {
                run_id,
                answer: None,
                ..
            },
            _,
        )] => Ok(run_id),
        _ => Err(SessionError::Other("invalid answer stamp".into())),
    }
}

impl BatchEffect {
    pub(super) fn answer(stamp: super::service::AnswerStamp) -> Self {
        Self::Answer(Arc::new(AnswerWrite {
            stamp,
            included: Default::default(),
        }))
    }
}

impl AnswerWrite {
    pub(super) fn apply(&self, events: &mut [(SessionEvent, i64)]) {
        if self.included.get().is_some() {
            if let [(SessionEvent::AssistantRunMeta { answer, .. }, _)] = events {
                *answer = Some(self.stamp.value.clone());
            }
        }
    }
}

#[derive(Clone)]
pub enum BatchEffect {
    Answer(Arc<AnswerWrite>),
    CommitFolds(Arc<FoldWrite>),
    Retire(Retire),
    SplitClose,
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static OBSERVATION_PAUSE: std::sync::Arc<tokio::sync::Barrier>;
}

#[async_trait]
impl continuity::RecoverySource for SqliteEventStore {
    async fn read_page(
        &self,
        scope: &ScopeKey,
        after: Position,
        limit: u32,
    ) -> Result<Vec<continuity::RecoveryRecord>, SessionError> {
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(recovery_sql_error)?;
        continuity::export::session_page(&tx, scope, after, limit)
    }
}

impl SqliteEventStore {
    /// Serialize a short synchronous effect with history changes on this store.
    /// Never wait for the event writer while holding a workbench transaction.
    pub(crate) fn try_pin_history(
        &self,
        id: &SessionId,
        expected: HistoryPin,
    ) -> Option<impl Sized + '_> {
        let (guard, current) = self.try_pin_history_page(id, expected)?;
        (current == expected).then_some(guard)
    }

    /// A later append preserves stamped rows, but invalidates exact-head evidence.
    /// Return the surviving scope together with the lock protecting that decision.
    pub(crate) fn try_pin_history_page(
        &self,
        id: &SessionId,
        expected: HistoryPin,
    ) -> Option<(impl Sized + '_, HistoryPin)> {
        let key = session_id_to_string(id).ok()?;
        let conn = self.conn.try_lock().ok()?;
        let generation = observation::retire_generation(&conn, &key).ok()?;
        let current = match expected {
            HistoryPin::Retirement(previous) if previous == generation => expected,
            HistoryPin::Recovery(cut) if cut.retirement_generation == generation => {
                match observation::head_seq(&conn, &key).ok()?.cmp(&cut.head) {
                    std::cmp::Ordering::Equal => expected,
                    std::cmp::Ordering::Greater => HistoryPin::Retirement(generation),
                    std::cmp::Ordering::Less => return None,
                }
            }
            _ => return None,
        };
        Some((conn, current))
    }

    // A committed run marker, not a later lookup by display key, binds a live
    // producer to its incarnation. Queue admission also checks the claimed run.
    pub(crate) async fn scope_for_run(
        &self,
        id: &SessionId,
        seq: Option<EventSeq>,
        run: &str,
    ) -> Option<continuity::export::SourceScope> {
        let mut db = self.conn.lock().await;
        let tx = db.transaction().ok()?;
        let raw = serde_json::to_string(id).ok()?;
        let cursor:u64=tx.query_row("SELECT c.cursor FROM session_continuity_scopes c
            JOIN session_continuity_batches b ON b.scope_cursor=c.cursor
            JOIN session_events e ON e.session_id=c.session_id AND e.seq BETWEEN b.first_seq AND b.last_seq
            WHERE c.session_id=?1 AND (?2 IS NULL OR e.seq=?2) AND e.retired_at IS NULL
            AND e.event_type='run_started' AND json_extract(e.payload_json,'$.run_id')=?3
            GROUP BY c.cursor HAVING count(*)=1",rusqlite::params![raw,seq,run],|r|r.get(0)).ok()?;
        let (current, scope, at) = continuity::page(&tx, cursor.checked_sub(1), 1)
            .ok()?
            .pop()?;
        (cursor == current && &scope.session == id).then_some(continuity::export::SourceScope {
            scope,
            visibility: at.visibility,
        })
    }

    /// Validate the full incarnation before an original source creates a row.
    /// The binding is lexical, never inferred from a later lookup by display key.
    pub async fn with_recovery_scope<F: std::future::Future>(
        &self,
        scope: &ScopeKey,
        write: F,
    ) -> Result<F::Output, SessionError> {
        self.with_source_scope(scope, None, write).await
    }

    pub(super) async fn with_source_scope<F: std::future::Future>(
        &self,
        scope: &ScopeKey,
        expected: Option<u64>,
        write: F,
    ) -> Result<F::Output, SessionError> {
        let (source, visibility) = {
            let mut conn = self.conn.lock().await;
            let tx = conn.transaction().map_err(recovery_sql_error)?;
            let cursor = continuity::export::verify_scope(&tx, scope)?;
            let mask: Option<u8> = tx
                .query_row(
                    "SELECT source_mask FROM session_continuity_scopes WHERE cursor=?1",
                    [cursor],
                    |r| r.get(0),
                )
                .map_err(recovery_sql_error)?;
            let visibility = continuity::export::current_visibility(&tx, cursor)?;
            if expected.is_some_and(|v| v != visibility) {
                return Err(continuity::export::invalid());
            }
            (
                tx.path()
                    .filter(|path| !path.is_empty())
                    .zip(mask)
                    .map(|(path, mask)| (std::path::PathBuf::from(path), mask)),
                visibility,
            )
        };
        Ok(continuity::export::in_scope(
            continuity::export::SourceScope {
                scope: scope.clone(),
                visibility,
            },
            source,
            write,
        )
        .await)
    }
}

impl SqliteEventStore {
    pub(crate) async fn recovery_head(&self, id: &SessionId) -> Option<continuity::view::Head> {
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().ok()?;
        continuity::view::head(&tx, id)
    }

    /// Enumerate current, attributable incarnations by exclusive stable cursor.
    /// A page item names the last complete batch, regardless of its event count.
    pub async fn continuity_page(
        &self,
        after: Option<u64>,
        limit: u32,
    ) -> Result<Vec<(u64, ScopeKey, Position)>, SessionError> {
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(recovery_sql_error)?;
        let page = continuity::page(&tx, after, limit).map_err(recovery_sql_error)?;
        tx.commit().map_err(recovery_sql_error)?;
        Ok(page)
    }

    #[cfg(test)]
    pub(crate) async fn block_answer_commit(&self) -> tokio::sync::MutexGuard<'_, Connection> {
        self.conn.lock().await
    }

    /// Wrap an already-migrated `Connection`. Callers must invoke
    /// [`migrate_add_session_events`] on the connection before use; the
    /// `session_events_fts` BM25 mirror is ensured here automatically so every
    /// construction site (prod + tests) gets searchable events without extra
    /// wiring. Best-effort — if FTS5 is somehow unavailable, indexing simply
    /// degrades and `search_events` returns no hits.
    pub fn new(conn: Connection) -> Self {
        let _ = migrate_add_session_events_fts(&conn);
        Self {
            subagents_instance: Default::default(),
            #[cfg(unix)]
            recovery_wake: Default::default(),
            conn: Arc::new(Mutex::new(conn)),
            policy_leases: Default::default(),
            #[cfg(test)]
            policy_read_pause: Default::default(),
        }
    }

    fn invalidate_context_policy(&self, session: &str) {
        if let Some(token) = self
            .policy_leases
            .lock()
            .unwrap()
            .remove(session)
            .and_then(|weak| weak.upgrade())
        {
            token.cancel();
        }
    }

    #[cfg(test)]
    pub(crate) fn pause_context_read(
        &self,
        count: usize,
    ) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
        let pause = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        *self.policy_read_pause.lock().unwrap() = Some((count, pause.0.clone(), pause.1.clone()));
        pause
    }

    /// Insert one `session_events` row exactly as another build would have
    /// written it — past [`encode_row`], which is the point: a reader must
    /// cope with what is on disk, not with what this build would have put
    /// there. The ONE fixture for every "a row this build cannot read" test,
    /// in-crate and in `tests/` (`test-helpers`), here because `conn` is
    /// private.
    #[cfg(any(test, feature = "test-helpers"))]
    pub async fn insert_raw_row_for_test(
        &self,
        sid: &SessionId,
        seq: i64,
        event_type: &str,
        json: &str,
    ) {
        let conn = self.conn.lock().await;
        conn.execute(
            "INSERT INTO session_events (session_id, seq, event_type, payload_json, created_at) \
             VALUES (?1, ?2, ?3, ?4, 1)",
            params![session_id_to_string(sid).unwrap(), seq, event_type, json],
        )
        .unwrap();
    }
}

/// One `session_events` row, shaped and encoded before the connection lock is
/// taken so the transaction holds the lock only for the SQL itself.
struct EncodedRow {
    seq: i64,
    turn_id: Option<String>,
    event_type: &'static str,
    payload: String,
    created_at: i64,
    fts_body: Option<String>,
}

/// The schema version stamped on every row as `"v"`. Bumped when the payload
/// envelope itself changes shape — not when a variant is added, which the
/// `type` tag already names.
pub const SESSION_EVENT_SCHEMA_VERSION: u16 = 1;

/// The prefix of serde's rendered message for an unknown variant of ANY enum
/// at any depth — an unknown `type` tag and an unknown word inside a known
/// event's body render the same way. [`names_unknown_outer_variant`] appends
/// the row's own tag, which is what tells the two apart. Serde's wording,
/// not ours — pinned by
/// `tests::the_unknown_variant_guard_keys_on_serdes_own_wording`.
const UNKNOWN_VARIANT_PREFIX: &str = "unknown variant";

/// True iff serde's message says the row's `type` tag ITSELF is the unknown
/// variant: `unknown variant `<kind_tag>``. A known `type` whose body holds an
/// unknown inner word (`"outcome":"from_the_future"`) renders `unknown
/// variant `from_the_future`` and does not match — it is corruption to this
/// build, never a row a newer build could have marked skippable.
fn names_unknown_outer_variant(err: &str, kind_tag: &str) -> bool {
    err.starts_with(&format!("{UNKNOWN_VARIANT_PREFIX} `{kind_tag}`"))
}

/// A `session_events` row this build could not turn into a [`SessionEvent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndecodableRecord {
    pub seq: EventSeq,
    /// The row's `type` tag, when the payload was at least JSON.
    pub kind_tag: Option<String>,
    /// serde's rendered reason.
    pub error: String,
}

impl std::fmt::Display for UndecodableRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "seq {} (type `{}`) could not be decoded by this build: {}",
            self.seq,
            self.kind_tag.as_deref().unwrap_or("?"),
            self.error
        )
    }
}

/// One row, as [`decode_row`] read it.
// Not boxed: `query_rows` / `load_run_markers` build one per row and `fold_strict`
// moves it out at once; nearly every row is `Event`, so `Box` = one alloc per event.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum DecodedRow {
    Event(SessionEventRecord),
    /// A `type` this build does not know, on a row whose writer — a build that
    /// does know it — marked `ignorable: true`: skipped unread, by that
    /// writer's own policy.
    Skipped {
        seq: EventSeq,
        kind_tag: String,
    },
    Undecodable(UndecodableRecord),
}

/// One session's run markers as [`SessionEventStore::load_run_markers`]
/// hands them over: the decoded slice, or the first row of it this build
/// could not decode.
pub type MarkerSlice = Result<Vec<SessionEventRecord>, UndecodableRecord>;

/// Which of the two run anchors a retired row is — the two event kinds the
/// positional meta join reads (`session_projector::collect_run_spans`): an
/// opener moves the anchor, a meta marks the span the anchor names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetiredAnchorKind {
    RunStarted,
    RunMeta,
}

/// One retired `RunStarted` / `AssistantRunMeta` row as
/// [`SessionEventStore::load_retired_run_anchors`] hands it over: its
/// position and its kind, nothing of its payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetiredRunAnchor {
    pub seq: EventSeq,
    pub kind: RetiredAnchorKind,
}

/// The one encoder: `v` on every row, `ignorable` only when the policy table
/// says so (absent otherwise — never a literal `false`).
pub fn encode_row(event: &SessionEvent) -> Result<String, SessionError> {
    let mut v = serde_json::to_value(event)?;
    let serde_json::Value::Object(m) = &mut v else {
        return Err(SessionError::Storage(
            "event did not serialize to an object".into(),
        ));
    };
    m.insert("v".into(), SESSION_EVENT_SCHEMA_VERSION.into());
    if crate::session::events::ignorable(event) {
        m.insert("ignorable".into(), true.into());
    }
    Ok(v.to_string())
}

/// The one decoder. A `type` this build does not know AND `"ignorable": true`
/// on the row ⇒ [`DecodedRow::Skipped`]; a missing key reads as false; a known
/// `type` whose body will not parse is corruption, not skippable; anything
/// else ⇒ [`DecodedRow::Undecodable`].
pub fn decode_row(seq: EventSeq, created_at_ms: i64, json: &str) -> DecodedRow {
    let err = match serde_json::from_str::<SessionEvent>(json) {
        Ok(event) => {
            return DecodedRow::Event(SessionEventRecord {
                seq,
                event,
                created_at_ms,
            });
        }
        Err(e) => e,
    };
    let raw: Option<serde_json::Value> = serde_json::from_str(json).ok();
    let kind_tag = raw
        .as_ref()
        .and_then(|v| v["type"].as_str())
        .map(str::to_string);
    let error = err.to_string();
    let ignorable = raw
        .as_ref()
        .is_some_and(|v| v["ignorable"] == serde_json::Value::Bool(true));
    match kind_tag {
        Some(kind_tag) if ignorable && names_unknown_outer_variant(&error, &kind_tag) => {
            DecodedRow::Skipped { seq, kind_tag }
        }
        kind_tag => DecodedRow::Undecodable(UndecodableRecord {
            seq,
            kind_tag,
            error,
        }),
    }
}

/// The strict fold for the model-facing readers: `Skipped` rows are dropped
/// (debug-traced), and the first `Undecodable` refuses the whole slice.
pub fn fold_strict(rows: Vec<DecodedRow>) -> Result<Vec<SessionEventRecord>, UndecodableRecord> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        match row {
            DecodedRow::Event(r) => out.push(r),
            DecodedRow::Skipped { seq, kind_tag } => {
                tracing::debug!(seq, kind_tag, "session_events: ignorable row skipped");
            }
            DecodedRow::Undecodable(u) => return Err(u),
        }
    }
    Ok(out)
}

fn retire_range(
    tx: &rusqlite::Transaction<'_>,
    session_id: &SessionId,
    session_key: &str,
    from_seq: EventSeq,
    at: i64,
) -> Result<(usize, Option<u64>), SessionError> {
    // Only a standalone full reset changes the session incarnation. A
    // batch rewind, individual record retirement or fold retains the mode.
    if from_seq == 1 {
        // Keep the log append-only, but start raw recovery after this incarnation.
        let head = observation::head_seq(tx, session_key)?;
        tx.execute(
            "INSERT INTO session_raw_resets(session_id, through_seq) VALUES (?1, ?2)
                 ON CONFLICT(session_id) DO UPDATE SET through_seq=excluded.through_seq",
            params![session_key, head],
        )
        .map_err(recovery_sql_error)?;
        write_context_policy(
            tx,
            &session_id.to_key_string(),
            ContextMode::default(),
            true,
        )?;
    }
    let before = observation::retire_generation(tx, session_key)?;
    let n = retire_in_txn(tx, session_key, Retire::From(from_seq), at)
        .map_err(|e| SessionError::Storage(e.to_string()))?;
    if n > 0 {
        bump_retire_generation(tx, session_key)
            .map_err(|e| SessionError::Storage(e.to_string()))?;
    }
    let after = observation::retire_generation(tx, session_key)?;
    if n > 0 || after != before {
        continuity::record_batch(tx, session_key, None).map_err(recovery_sql_error)?;
    }
    if from_seq == 1 {
        continuity::close_incarnation(tx, session_key).map_err(recovery_sql_error)?;
    }
    Ok((n, (after != before).then_some(after)))
}

// Gateway handlers normally retire the log first. Direct metadata removal
// and expiry must cover a still-bound journal in the same transaction.
#[cfg(unix)]
pub(crate) fn retire_bound_metadata(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
) -> Result<Vec<continuity::revocation::Invalidation>, SessionError> {
    let Some(session) = SessionId::parse(key) else {
        return Ok(Vec::new());
    };
    let raw = session_id_to_string(&session)?;
    let guards = continuity::revocation::before(tx, &raw, true, Some((1, u64::MAX)))?;
    if !guards.is_empty() {
        retire_range(tx, &session, &raw, 1, crate::session::events::now_ms())?;
    }
    Ok(guards)
}

/// Retire a range inside an already-open transaction. Returns how many rows
/// this newly retired.
///
/// Takes the `Transaction` itself, not a `Connection`: "inside the
/// transaction" is then a type invariant — a caller that wants to retire in
/// autocommit mode (and so let a failed batch keep its retirement) has no
/// value of this type to hand over.
///
/// `retired_at IS NULL` makes both arms idempotent: a second retire of the
/// same range matches nothing and reports 0. An out-of-range seq saturates to
/// `i64::MAX`, which is exact in both arms: `From` then matches no row (it
/// must not widen downward and retire events the caller never named), and
/// `Through` matches every row, which IS "everything at or below a bound no
/// stored seq can exceed".
///
/// `From` also drops the retired rows from the BM25 mirror, or `recall_events`
/// would hand the model the very content `chat.clear` / `chat.rewind` just
/// erased. The FTS table is a derived index, not the log, so a physical
/// delete there does not break the append-only guarantee. `Through` keeps
/// the mirror: compaction evicts turns from the prompt but they must stay
/// recallable, so `recall_events` can still surface a detail the summary
/// abstracted away — deleting the FTS rows would make the "compaction is not
/// a net loss" contract false. `Through` is reached only as the `retire`
/// argument of [`SessionEventStore::append_batch`]; `From` also has the
/// standalone [`SessionEventStore::retire_from`].
fn retire_in_txn(
    tx: &rusqlite::Transaction<'_>,
    session_key: &str,
    retire: Retire,
    at: i64,
) -> rusqlite::Result<usize> {
    match retire {
        Retire::From(from_seq) => {
            let from_val = i64::try_from(from_seq).unwrap_or(i64::MAX);
            let n = tx.execute(
                "UPDATE session_events SET retired_at = ?3
                 WHERE session_id = ?1 AND seq >= ?2 AND retired_at IS NULL",
                params![session_key, from_val, at],
            )?;
            let erased = tx.execute(
                "DELETE FROM session_events_fts WHERE session_id = ?1 AND seq >= ?2",
                params![session_key, from_val],
            )?;
            if n == 0 && erased > 0 {
                bump_retire_generation(tx, session_key)?;
            }
            Ok(n)
        }
        Retire::Through {
            through: through_seq,
            ..
        } => {
            let through_val = i64::try_from(through_seq).unwrap_or(i64::MAX);
            tx.execute(
                "UPDATE session_events SET retired_at = ?3
                 WHERE session_id = ?1 AND seq <= ?2 AND retired_at IS NULL",
                params![session_key, through_val, at],
            )
        }
    }
}

// A tail edit already covers every later summary. A single-row erasure
// also has to follow the original -> summary -> enclosing summary chain.
fn invalidate_summaries(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
    seq: u64,
    at: i64,
) -> Result<(), SessionError> {
    let mut erased = HashSet::from([seq]);
    let snapshot = SqliteFoldRecovery {
        conn: tx,
        session_key: key,
    };
    let mut corrupt = Vec::new();
    let records = snapshot.fold_records(Some(&mut corrupt))?;
    // An undecodable checkpoint never grants access. Only isolate its
    // marked summary when the exact atomic batch layout proves provenance.
    // A readable companion takes precedence and is handled by reference below.
    for (checkpoint, created_at) in corrupt {
        if checkpoint < seq || checkpoint < 2 {
            continue;
        }
        let candidate = checkpoint - 1;
        let payload: Option<String> = tx
            .query_row(
                "SELECT payload_json FROM session_events WHERE session_id=?1 AND seq=?2
             AND event_type='system_message' AND created_at=?3",
                params![key, candidate, created_at],
                |row| row.get(0),
            )
            .optional()
            .map_err(recovery_sql_error)?;
        let Some(payload) = payload else { continue };
        if let DecodedRow::Event(SessionEventRecord {
            event: SessionEvent::SystemMessage {
                turn_id, content, ..
            },
            ..
        }) = decode_row(candidate, created_at, &payload)
        {
            let reference = turn_id.to_string();
            let companion = records.iter().any(|r| {
                r.seq == checkpoint + 1 && r.created_at_ms == created_at
                    && checkpoint_span(r).is_some()
                    && matches!(&r.event, SessionEvent::FoldRecorded { summary_ref, .. } if summary_ref == &reference)
            });
            if !companion && crate::context::compact::is_summary_text(&content) {
                erased.insert(candidate);
            }
        }
    }
    for record in records {
        let (SessionEvent::CompactionPerformed {
            from_seq,
            to_seq,
            summary_ref,
            ..
        }
        | SessionEvent::FoldRecorded {
            from_seq,
            to_seq,
            summary_ref,
            ..
        }) = record.event
        else {
            continue;
        };
        if !erased.iter().any(|s| from_seq <= *s && *s <= to_seq) {
            continue;
        }
        let summary: Option<u64> = tx
            .query_row(
                "SELECT seq FROM session_events WHERE session_id=?1 AND turn_id=?2
             AND event_type='system_message' AND seq>?3 AND seq<?4",
                params![key, summary_ref, to_seq, record.seq],
                |r| r.get(0),
            )
            .optional()
            .map_err(recovery_sql_error)?;
        if let Some(summary) = summary {
            erased.insert(summary);
        }
    }
    for summary in erased.into_iter().filter(|s| *s != seq) {
        tx.execute(
            "UPDATE session_events SET retired_at=?3
                 WHERE session_id=?1 AND seq=?2 AND retired_at IS NULL",
            params![key, summary, at],
        )
        .map_err(recovery_sql_error)?;
        tx.execute(
            "DELETE FROM session_events_fts WHERE session_id=?1 AND seq=?2",
            params![key, summary],
        )
        .map_err(recovery_sql_error)?;
    }
    Ok(())
}

// Only after commit, while still holding the event-store lock. A failed
// filesystem cleanup cannot turn a committed edit into a retryable write.
pub(super) fn clean_retired_sources(
    conn: &Connection,
    id: &SessionId,
    key: &str,
    from: u64,
    to: u64,
    closed_through: Option<u64>,
    store_unused: bool,
) -> Result<(), SessionError> {
    let cutoff = closed_through.unwrap_or(i64::MAX as u64);
    let snapshot = SqliteFoldRecovery {
        conn,
        session_key: key,
    };
    let spans: Vec<_> = snapshot
        .fold_records(Some(&mut Vec::new()))?
        .iter()
        .filter_map(checkpoint_span)
        .collect();
    let mut stmt = conn
        .prepare(
            "SELECT seq,created_at,payload_json,retired_at IS NOT NULL,
                    seq IN (SELECT seq FROM session_events_fts WHERE session_id=?1)
                 FROM session_events WHERE session_id=?1 AND (event_type='tool_result'
                    OR (seq>?2 AND event_type IN ('tool_call_requested','tool_error','tool_call_denied')))
                 ORDER BY seq",
        )
        .map_err(recovery_sql_error)?;
    let mut rows = stmt
        .query(params![key, cutoff])
        .map_err(recovery_sql_error)?;
    let mut removed = Vec::new();
    let mut retained = HashSet::new();
    let mut newer_sources = Vec::new();
    let mut pending_calls = HashSet::new();
    let mut unreadable = None;
    let mut affected = false;
    let whole = from <= 1 && to == u64::MAX;
    let mut clear = whole;
    while let Some(row) = rows.next().map_err(recovery_sql_error)? {
        let seq: u64 = row.get(0).map_err(recovery_sql_error)?;
        let retired: bool = row.get(3).map_err(recovery_sql_error)?;
        let remove = seq <= cutoff && (from..=to).contains(&seq) && retired;
        affected |= remove;
        clear &= remove || seq > cutoff;
        // A whole-generation reset owns even results that never reached the
        // journal. Only surviving owners need to be decoded in this case.
        if whole && remove && closed_through.is_some() {
            continue;
        }
        // A previous genuine deletion can no longer pin a shared digest.
        let erased = retired
            && !remove
            && !(row.get::<_, bool>(4).map_err(recovery_sql_error)?
                && spans
                    .iter()
                    .any(|&(start, end)| (start..=end).contains(&seq)));
        // In sequence order an erased event can only close an earlier live
        // request. After a full reset no such request survives to need it.
        if erased && pending_calls.is_empty() {
            continue;
        }
        let record = match recovery_record(row) {
            Ok(Some(record)) => record,
            Ok(None) => continue,
            Err(err) => {
                unreadable = Some(err);
                continue;
            }
        };
        let (turn_id, output) = match record.event {
            SessionEvent::ToolResult {
                turn_id,
                call_id,
                output,
                ..
            } => {
                pending_calls.remove(&(turn_id, call_id));
                if erased {
                    continue;
                }
                (turn_id, output)
            }
            SessionEvent::ToolCallRequested {
                turn_id, call_id, ..
            } => {
                if !erased {
                    pending_calls.insert((turn_id, call_id));
                }
                continue;
            }
            SessionEvent::ToolCallDenied {
                turn_id, call_id, ..
            }
            | SessionEvent::ToolError {
                turn_id, call_id, ..
            } => {
                pending_calls.remove(&(turn_id, call_id));
                continue;
            }
            _ => continue,
        };
        let mut refs = output.metadata.linked_sources;
        if let Some(super::events::ToolResultSource::Archived(primary)) = output.metadata.source {
            refs.push(primary);
        }
        if remove {
            removed.extend(refs);
        } else {
            for source in refs {
                if seq > cutoff {
                    newer_sources.push((turn_id, source.clone()));
                }
                retained.insert(source.digest);
            }
        }
    }
    let Some(blobs) = super::raw_view::scoped_store(&id.to_key_string()) else {
        // Files can be published before their ToolResult is committed.
        return if affected || !pending_calls.is_empty() || (whole && !store_unused) {
            Err(SessionError::Storage(
                "tool result store unavailable".into(),
            ))
        } else {
            Ok(())
        };
    };
    // A cache failure cannot excuse skipping the independent raw deletion.
    let mut errors = Vec::new();
    let mut attempt = |result: std::io::Result<()>| {
        if let Err(err) = result {
            errors.push(err.to_string());
        }
    };
    if whole || affected {
        attempt(blobs.invalidate_session_cache(&newer_sources, &pending_calls));
    }
    // A pending call may already own raw bytes. It cannot authorize a
    // searchable cache entry without a committed reference to its content.
    if !pending_calls.is_empty() {
        errors.push("newer tool calls still pending".into());
    } else if clear && closed_through.is_none() {
        attempt(blobs.delete_session_raw());
    } else if let Some(err) = unreadable {
        errors.push(err.to_string());
    } else if clear {
        attempt(blobs.delete_session_raw_except(&retained));
    } else {
        for source in removed {
            if !retained.contains(&source.digest) {
                attempt(blobs.delete_raw(&source));
            }
        }
    }
    if !errors.is_empty() {
        return Err(SessionError::Storage(errors.join(", ")));
    }
    Ok(())
}

fn finish_retirement(
    conn: &Connection,
    id: &SessionId,
    key: &str,
    sources: Option<(u64, u64)>,
    #[cfg(unix)] guards: Vec<continuity::revocation::Invalidation>,
) -> Result<(), SessionError> {
    #[cfg(unix)]
    if !guards.is_empty() {
        return continuity::revocation::after(conn, guards);
    }
    if let Some((from, to)) = sources {
        if let Err(err) = clean_retired_sources(conn, id, key, from, to, None, true) {
            tracing::warn!(%err, "retired raw source cleanup incomplete");
        }
    }
    Ok(())
}

fn replay_effective_input(
    tx: &rusqlite::Transaction<'_>,
    session_key: &str,
    call_id: &str,
) -> Result<Option<EffectiveInputRecord>, SessionError> {
    let mut stmt = tx
        .prepare(
            "SELECT seq, payload_json, created_at FROM session_events
             WHERE session_id = ?1 AND event_type = ?2 AND retired_at IS NULL ORDER BY seq ASC",
        )
        .map_err(|e| SessionError::Storage(e.to_string()))?;
    let rows = stmt
        .query_map(params![session_key, "tool_call_effective_input"], |row| {
            let seq: i64 = row.get(0)?;
            let payload: String = row.get(1)?;
            let created_at: i64 = row.get(2)?;
            Ok((seq, payload, created_at))
        })
        .map_err(|e| SessionError::Storage(e.to_string()))?;

    let mut found: Option<EffectiveInputRecord> = None;
    for row in rows {
        let (seq, payload, created_at) = row.map_err(|e| SessionError::Storage(e.to_string()))?;
        let seq = u64::try_from(seq)
            .map_err(|_| SessionError::Storage(format!("stored seq {seq} is negative")))?;
        let event = match decode_row(seq, created_at, &payload) {
            DecodedRow::Event(record) => record.event,
            DecodedRow::Skipped { .. } => continue,
            DecodedRow::Undecodable(record) => {
                return Err(SessionError::UndecodableRecord(record));
            }
        };
        if let SessionEvent::ToolCallEffectiveInput {
            turn_id,
            call_id: id,
            input,
            at,
        } = event
        {
            if id == call_id {
                // A second marker makes the true input ambiguous: fail closed.
                if found.is_some() {
                    return Ok(None);
                }
                found = Some(EffectiveInputRecord { turn_id, input, at });
            }
        }
    }
    Ok(found)
}

struct ReplayCursor {
    attempts: u32,
    state: String,
    token: String,
    lease_until: Timestamp,
    generation: RetireGeneration,
}

impl ReplayCursor {
    fn is_live(&self, now: Timestamp, generation: RetireGeneration) -> bool {
        self.state == REPLAY_STATE_ACTIVE && self.lease_until > now && self.generation == generation
    }

    fn decode(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            attempts: row.get(0)?,
            state: row.get(1)?,
            token: row.get(2)?,
            lease_until: row.get(3)?,
            generation: row.get(4)?,
        })
    }
}

fn dispatch_cursor(
    conn: &Connection,
    session_key: &str,
    dispatch: &ReplayDispatch,
) -> Result<Option<ReplayCursor>, SessionError> {
    conn.query_row(
        "SELECT attempts, state, claim_token, lease_until, claim_generation
         FROM session_replay_cursors WHERE session_id = ?1 AND request_seq = ?2
           AND request_seq > 0 AND turn_id = ?3 AND call_id = ?4",
        params![
            session_key,
            dispatch.request_seq,
            dispatch.key.turn_id.to_string(),
            dispatch.key.call_id
        ],
        ReplayCursor::decode,
    )
    .optional()
    .map_err(recovery_sql_error)
}

fn legacy_cursor(
    conn: &Connection,
    session_key: &str,
    dispatch: &ReplayDispatch,
) -> Result<Option<(ReplayCursor, EventSeq)>, SessionError> {
    conn.query_row(
        "SELECT attempts, state, claim_token, lease_until, claim_generation, legacy_through_seq
         FROM session_replay_cursors WHERE session_id = ?1 AND request_seq = 0 AND call_id = ?2",
        params![session_key, dispatch.key.call_id],
        |row| Ok((ReplayCursor::decode(row)?, row.get(5)?)),
    )
    .optional()
    .map_err(recovery_sql_error)
}

fn matches_replay_dispatch(
    conn: &Connection,
    session_key: &str,
    candidate: &ReplayCandidate,
) -> Result<bool, SessionError> {
    let request_seq = candidate.dispatch.request_seq;
    let (rows, retired) = read_execution_rows(conn, session_key, &candidate.dispatch.key)?;
    if ToolExecutionEvidence::from_rows(&rows)
        .replay_candidate(candidate.cut, retired)
        .as_ref()
        != Some(candidate)
    {
        return Ok(false);
    }
    let latest_run_boundary = conn
        .query_row(
            "SELECT seq, event_type FROM session_events
             WHERE session_id = ?1 AND retired_at IS NULL
               AND event_type IN ('run_started', 'run_finished')
             ORDER BY seq DESC LIMIT 1",
            [session_key],
            |row| Ok((row.get::<_, EventSeq>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(recovery_sql_error)?;
    Ok(latest_run_boundary.is_some_and(|(seq, kind)| seq < request_seq && kind == "run_started"))
}

fn current_claim(
    conn: &Connection,
    session_key: &str,
    claim: &ReplayClaim,
    now: Timestamp,
) -> Result<bool, SessionError> {
    let generation = observation::retire_generation(conn, session_key)?;
    if generation != claim.candidate.cut.retirement_generation {
        return Ok(false);
    }
    let Some(cursor) = dispatch_cursor(conn, session_key, &claim.candidate.dispatch)? else {
        return Ok(false);
    };
    Ok(cursor.is_live(now, generation)
        && cursor.attempts == 1
        && cursor.token == claim.token
        && matches_replay_dispatch(conn, session_key, &claim.candidate)?)
}

fn finish_replay_cursor(
    conn: &Connection,
    session_key: &str,
    dispatch: &ReplayDispatch,
    token: &str,
    expected_state: &str,
    state: &str,
) -> Result<bool, SessionError> {
    let updated = conn
        .execute(
            "UPDATE session_replay_cursors SET state = ?5, claim_token = '', lease_until = 0
         WHERE session_id = ?1 AND request_seq = ?2 AND request_seq > 0
           AND turn_id = ?3 AND call_id = ?4 AND state = ?7 AND claim_token = ?6",
            params![
                session_key,
                dispatch.request_seq,
                dispatch.key.turn_id.to_string(),
                dispatch.key.call_id,
                state,
                token,
                expected_state,
            ],
        )
        .map_err(recovery_sql_error)?;
    Ok(updated == 1)
}

fn bump_retire_generation(
    tx: &rusqlite::Transaction<'_>,
    session_key: &str,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO session_retire_generations (session_id, generation) VALUES (?1, 1)
         ON CONFLICT(session_id) DO UPDATE SET generation = generation + 1",
        params![session_key],
    )?;
    tx.execute(
        "UPDATE session_continuity_scopes SET source_mask=0 WHERE session_id=?1",
        [session_key],
    )?;
    // Retain only a request tombstone, never a stale summary after an edit.
    tx.execute(
        "UPDATE session_view_folds SET payload=NULL WHERE session_id=?1 AND payload IS NOT NULL",
        [session_key],
    )?;
    activity::retire(tx, session_key)
}

/// Raise NORMAL to FULL for this transaction, leaving stricter connections intact.
/// Failing to restore NORMAL after a commit only leaves a stronger setting.
pub(crate) fn with_synchronous_full<T>(
    conn: &mut Connection,
    f: impl FnOnce(&mut Connection) -> T,
) -> Result<T, SessionError> {
    let (journal, level): (String, i64) = conn
        .query_row(
            "SELECT journal_mode, synchronous FROM pragma_journal_mode, pragma_synchronous",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(recovery_sql_error)?;
    if journal == "off" || (journal == "memory" && conn.path().is_some_and(|p| !p.is_empty())) {
        return Err(SessionError::Storage(
            "persistent journal unavailable for receipt".into(),
        ));
    }
    #[cfg(target_os = "macos")]
    conn.execute_batch("PRAGMA fullfsync=ON")
        .map_err(|e| SessionError::Storage(format!("PRAGMA fullfsync=ON: {e}")))?;
    if level >= 2 {
        return Ok(f(conn));
    }
    conn.execute_batch("PRAGMA synchronous=FULL")
        .map_err(|e| SessionError::Storage(format!("PRAGMA synchronous=FULL: {e}")))?;
    let out = f(conn);
    if let Err(e) = conn.execute_batch("PRAGMA synchronous=NORMAL") {
        tracing::warn!(
            error = %e,
            "append_batch: could not restore PRAGMA synchronous=NORMAL"
        );
    }
    Ok(out)
}

/// The transaction itself: `BEGIN IMMEDIATE`, retire, insert every row,
/// `COMMIT`. An error before `commit` drops the uncommitted transaction
/// and rolls it back (rusqlite's default
/// `DropBehavior::Rollback`) — so a batch whose third row collides leaves rows
/// one and two behind with it, and leaves the retired range live.
fn write_batch(
    conn: &mut Connection,
    session_id: &SessionId,
    session_key: &str,
    rows: &[EncodedRow],
    effect: Option<BatchEffect>,
    at: i64,
    tracked: &[&ToolExecutionKey],
) -> Result<(), SessionError> {
    let tx = begin_event_write(conn)?;
    for key in tracked {
        let (rows, retired) = read_execution_rows(&tx, session_key, key)?;
        if retired || !rows.is_empty() {
            return Err(tool_execution::refused(
                "tracked call key already has durable evidence",
            ));
        }
    }
    // Retire FIRST so the batch's own rows, appended after, stay live.
    let mut retirement = None;
    let sources = match effect {
        Some(BatchEffect::Retire(Retire::From(from))) => Some((from, u64::MAX)),
        _ => None,
    };
    #[cfg(unix)]
    let invalidation = if matches!(effect, Some(BatchEffect::Retire(_))) {
        continuity::revocation::before(&tx, session_key, false, sources)?
    } else {
        Vec::new()
    };
    if let Some(BatchEffect::Retire(r)) = effect {
        let before = observation::retire_generation(&tx, session_key)?;
        let retired = retire_in_txn(&tx, session_key, r, at)
            .map_err(|e| SessionError::Storage(e.to_string()))?;
        // The head-side condition (see `Retire::Through`): checked inside the
        // transaction, so it and the commit cannot be separated by a
        // `retire_from` on another path. Returning drops `tx` uncommitted,
        // which rolls the retire back with nothing inserted.
        if let Retire::Through { live, .. } = r {
            if retired != live {
                return Err(SessionError::RetireSpanChanged {
                    expected: live,
                    found: retired,
                });
            }
        }
        if retired > 0 {
            bump_retire_generation(&tx, session_key)
                .map_err(|e| SessionError::Storage(e.to_string()))?;
        }
        let after = observation::retire_generation(&tx, session_key)?;
        retirement = (after != before).then_some(after);
    }
    if rows
        .iter()
        .any(|row| matches!(row.event_type, "run_finished" | "resume_attempted"))
    {
        let generation = observation::retire_generation(&tx, session_key)?;
        let active = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM session_replay_cursors
             WHERE session_id = ?1 AND state = 'active' AND claim_generation = ?2
               AND lease_until > ?3)",
                params![session_key, generation, crate::session::events::now_ms()],
                |row| row.get::<_, bool>(0),
            )
            .map_err(recovery_sql_error)?;
        if active {
            return Err(SessionError::ReplayInProgress);
        }
    }
    for row in rows
        .iter()
        .filter(|row| matches!(row.event_type, "tool_result" | "tool_error"))
    {
        // A reservation transfers the right to answer this dispatch to the
        // replay or repair transaction, even if the original worker wakes late.
        let reserved = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM session_replay_cursors AS cursor
                 WHERE cursor.session_id = ?1 AND cursor.turn_id = ?2 AND cursor.request_seq > 0
                   AND cursor.call_id = json_extract(?3, '$.call_id')
                   AND EXISTS(SELECT 1 FROM session_events AS request
                       WHERE request.session_id = cursor.session_id
                         AND request.seq = cursor.request_seq AND request.retired_at IS NULL))",
                params![session_key, row.turn_id, row.payload],
                |row| row.get::<_, bool>(0),
            )
            .map_err(recovery_sql_error)?;
        if reserved {
            return Err(tool_execution::refused("recovery owns this tool response"));
        }
    }
    for row in rows
        .iter()
        .filter(|row| row.event_type == "resume_attempted")
    {
        let duplicate = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM session_events
             WHERE session_id = ?1 AND event_type = 'resume_attempted' AND retired_at IS NULL
                AND json_extract(payload_json, '$.target') = json_extract(?2, '$.target')
                AND json_extract(payload_json, '$.attempt') = json_extract(?2, '$.attempt'))",
                params![session_key, row.payload],
                |row| row.get::<_, bool>(0),
            )
            .map_err(recovery_sql_error)?;
        if duplicate {
            return Err(SessionError::ReplayInProgress);
        }
    }
    insert_event_rows(&tx, session_key, rows)?;
    activity::record_batch(&tx, session_key, rows, effect)?;
    commit_event_write(tx)
        .map_err(|err| reconcile_retirement(conn, session_key, retirement, err))?;
    index_event_rows(conn, session_key, rows);
    finish_retirement(
        conn,
        session_id,
        session_key,
        sources,
        #[cfg(unix)]
        invalidation,
    )
}

// The generation must have advanced in this transaction. An unchanged value
// cannot distinguish an empty retirement from a rolled-back write.
fn reconcile_retirement(
    conn: &Connection,
    key: &str,
    expected: Option<RetireGeneration>,
    mut error: SessionError,
) -> SessionError {
    if let (Some(expected), SessionError::AppendOutcomeUnknown(reason)) = (expected, &mut error) {
        let visible =
            observation::retire_generation(conn, key).is_ok_and(|value| value == expected);
        let status = if visible { "visible" } else { "unconfirmed" };
        reason.push_str(&format!(", retirement generation {expected} {status}"));
    }
    error
}

fn begin_event_write(conn: &mut Connection) -> Result<rusqlite::Transaction<'_>, SessionError> {
    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| SessionError::Storage(format!("append_batch BEGIN IMMEDIATE failed: {e}")))
}

fn insert_event_rows(
    tx: &rusqlite::Transaction<'_>,
    session_key: &str,
    rows: &[EncodedRow],
) -> Result<(), SessionError> {
    for row in rows {
        tx.execute(
            "INSERT INTO session_events
             (session_id, seq, turn_id, event_type, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                session_key,
                row.seq,
                row.turn_id,
                row.event_type,
                row.payload,
                row.created_at,
            ],
        )
        .map_err(|e| SessionError::Storage(e.to_string()))?;
    }
    let inserted = rows.first().zip(rows.last()).map(|(first, last)| {
        // encode_event_row already checked the lossless EventSeq -> i64 conversion.
        (first.seq as EventSeq, last.seq as EventSeq)
    });
    continuity::record_batch(tx, session_key, inserted).map_err(recovery_sql_error)
}

fn commit_event_write(tx: rusqlite::Transaction<'_>) -> Result<(), SessionError> {
    tx.commit().map_err(|e| {
        SessionError::AppendOutcomeUnknown(format!(
            "storage error: append_batch COMMIT failed: {e}"
        ))
    })
}

fn encode_event_row(
    seq: EventSeq,
    event: &SessionEvent,
    at: Timestamp,
) -> Result<EncodedRow, SessionError> {
    let seq = i64::try_from(seq)
        .map_err(|_| SessionError::Storage(format!("seq {seq} exceeds i64::MAX")))?;
    Ok(EncodedRow {
        seq,
        turn_id: extract_turn_id(event).map(|id| id.to_string()),
        event_type: event_type_tag(event),
        payload: encode_row(event)?,
        created_at: at,
        fts_body: render_event_text(event),
    })
}

/// Reconciliation compares the exact inserted row, including a private write
/// nonce. A separate command with an identical attempt cannot supply this proof.
fn reconcile_tool_execution(
    conn: &Connection,
    session_key: &str,
    candidate: &EncodedRow,
    seq: EventSeq,
    error: SessionError,
) -> Result<ToolExecutionAppend, SessionError> {
    let found = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_events
          WHERE session_id = ?1 AND seq = ?2 AND payload_json = ?3
            AND event_type = ?4 AND created_at = ?5 AND retired_at IS NULL)",
        params![
            session_key,
            candidate.seq,
            candidate.payload,
            candidate.event_type,
            candidate.created_at
        ],
        |row| row.get::<_, bool>(0),
    );
    match found {
        Ok(true) => Ok(ToolExecutionAppend::Reconciled(seq)),
        _ => Err(error),
    }
}

/// Check the resolved capability and effective input inside the admission
/// transaction. This also covers concurrent hosts, hook rewrites and child calls.
/// Withheld inputs cannot establish that two operations differ.
fn unresolved_operation(
    conn: &Connection,
    session: &str,
    attempt: &tool_execution::ToolExecutionAttempt,
    parent: Option<&ToolExecutionKey>,
) -> Result<bool, SessionError> {
    use tool_execution::ToolExecutionInputEvidence::PublicJson;
    let mut stmt = conn.prepare_cached(
        "SELECT a.seq, a.created_at, a.payload_json, EXISTS (
             SELECT 1 FROM session_events r INDEXED BY idx_session_attempt_settlement
             WHERE r.session_id = a.session_id AND r.turn_id = a.turn_id
               AND r.event_type = 'tool_execution_settled' AND json_valid(r.payload_json)
               AND json_extract(r.payload_json,'$.attempt_id') = json_extract(a.payload_json,'$.attempt.attempt_id')
               AND json_extract(r.payload_json,'$.settlement') IN ('outcome_unknown','failed','cancelled')
         )
         FROM session_events a
         WHERE a.session_id = ?1 AND a.event_type = 'tool_execution_admitted'
           AND json_extract(a.payload_json,'$.attempt.target.name') = ?2
           AND NOT EXISTS (
             SELECT 1 FROM session_events s INDEXED BY idx_session_attempt_settlement
             WHERE s.session_id = a.session_id AND s.turn_id = a.turn_id
               AND s.event_type = 'tool_execution_settled' AND json_valid(s.payload_json)
               AND json_extract(s.payload_json,'$.attempt_id') = json_extract(a.payload_json,'$.attempt.attempt_id')
               AND json_extract(s.payload_json,'$.key.call_id') = json_extract(a.payload_json,'$.key.call_id')
               AND (json_extract(s.payload_json,'$.settlement') IN ('authorization_refused_before_entry','read_only_failed')
                 OR (json_extract(s.payload_json,'$.settlement') = 'succeeded' AND EXISTS (
                   SELECT 1 FROM session_events e INDEXED BY idx_session_result_delivery
                   WHERE e.session_id = a.session_id AND e.turn_id = a.turn_id
                     AND e.event_type = 'tool_result' AND json_valid(e.payload_json)
                     AND e.seq > s.seq
                     AND json_extract(e.payload_json,'$.call_id') = json_extract(a.payload_json,'$.key.call_id')
                 )))
           )"
    ).map_err(recovery_sql_error)?;
    let mut rows = stmt
        .query(params![session, attempt.target.name])
        .map_err(recovery_sql_error)?;
    while let Some(row) = rows.next().map_err(recovery_sql_error)? {
        let payload: String = row.get(2).map_err(recovery_sql_error)?;
        let (prior_key, prior) = match decode_row(
            row.get(0).map_err(recovery_sql_error)?,
            row.get(1).map_err(recovery_sql_error)?,
            &payload,
        ) {
            DecodedRow::Event(SessionEventRecord {
                event: SessionEvent::ToolExecutionAdmitted { key, attempt, .. },
                ..
            }) => (key, attempt),
            _ => return Err(tool_execution::refused("invalid operation evidence")),
        };
        // A facade can delegate to its own capability. Only the direct, still
        // active parent is part of this dispatch. Siblings remain independent.
        if Some(&prior_key) == parent {
            let (rows, retired) = read_execution_rows(conn, session, &prior_key)?;
            if !retired
                && ToolExecutionEvidence::from_rows(&rows).active_attempt()
                    == Some(prior.attempt_id)
            {
                continue;
            }
        }
        // A fresh authorized invocation may use the same trusted replay contract.
        if matches!(
            &attempt.replay,
            Some(
                tool_execution::ReplayAttestation::V1 { .. }
                    | tool_execution::ReplayAttestation::V2 { .. }
            )
        ) && attempt.replay == prior.replay
            && row.get::<_, bool>(3).map_err(recovery_sql_error)?
            && matches!((&prior.input, &attempt.input), (PublicJson(a), PublicJson(b)) if a == b)
        {
            continue;
        }
        if prior.target == attempt.target
            && !matches!((&prior.input, &attempt.input), (PublicJson(a), PublicJson(b)) if a != b)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn read_execution_rows(
    conn: &Connection,
    session_key: &str,
    key: &ToolExecutionKey,
) -> Result<(Vec<SessionEventRecord>, bool), SessionError> {
    // The event primary key also satisfies ORDER BY, but choosing it here can
    // read every event in a session for each tool admission or recovery write.
    let mut stmt = conn.prepare_cached(
        "SELECT seq, created_at, payload_json, retired_at IS NOT NULL
         FROM session_events INDEXED BY idx_session_events_session_turn
         WHERE session_id = ?1 AND turn_id = ?2
           AND (event_type IN ('tool_execution_tracked', 'tool_execution_admitted', 'tool_execution_settled')
                OR (retired_at IS NULL AND event_type IN
                    ('tool_call_requested', 'tool_call_effective_input', 'tool_result', 'tool_error',
                     'tool_call_approved', 'tool_call_denied', 'tool_call_parked')))
         ORDER BY seq ASC",
    ).map_err(recovery_sql_error)?;
    let mut rows = stmt
        .query(params![session_key, key.turn_id.to_string()])
        .map_err(recovery_sql_error)?;
    let mut related = Vec::new();
    let mut retired = false;
    while let Some(row) = rows.next().map_err(recovery_sql_error)? {
        let seq = row.get(0).map_err(recovery_sql_error)?;
        let at = row.get(1).map_err(recovery_sql_error)?;
        let payload: String = row.get(2).map_err(recovery_sql_error)?;
        let is_retired: bool = row.get(3).map_err(recovery_sql_error)?;
        if is_retired {
            retired |=
                retired_execution_call_id(&payload).is_none_or(|call_id| call_id == key.call_id);
            continue;
        }
        match decode_row(seq, at, &payload) {
            DecodedRow::Event(record)
                if tool_execution::call_key(&record.event)
                    == Some((key.turn_id, key.call_id.as_str())) =>
            {
                related.push(record)
            }
            DecodedRow::Undecodable(error) => return Err(SessionError::UndecodableRecord(error)),
            _ => {}
        }
    }
    Ok((related, retired))
}

fn retired_execution_call_id(payload: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(payload).ok()?;
    Some(value.get("key")?.get("call_id")?.as_str()?.to_owned())
}

fn read_retired_tool_executions(
    conn: &Connection,
    session_key: &str,
) -> Result<RetiredToolExecutions, SessionError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT turn_id, payload_json FROM session_events WHERE session_id = ?1
           AND retired_at IS NOT NULL AND event_type IN
               ('tool_execution_tracked', 'tool_execution_admitted', 'tool_execution_settled')",
        )
        .map_err(recovery_sql_error)?;
    let mut rows = stmt
        .query(params![session_key])
        .map_err(recovery_sql_error)?;
    let mut retired = RetiredToolExecutions::default();
    while let Some(row) = rows.next().map_err(recovery_sql_error)? {
        let turn_id: String = row.get(0).map_err(recovery_sql_error)?;
        let turn_id = TurnId::parse_str(&turn_id).map_err(|_| {
            tool_execution::refused("retired execution evidence has invalid turn identity")
        })?;
        let payload: String = row.get(1).map_err(recovery_sql_error)?;
        if let Some(call_id) = retired_execution_call_id(&payload) {
            retired.calls.entry(turn_id).or_default().insert(call_id);
        } else {
            retired.turns.insert(turn_id);
        }
    }
    Ok(retired)
}

fn next_event_seq(
    tx: &rusqlite::Transaction<'_>,
    session_key: &str,
) -> Result<EventSeq, SessionError> {
    observation::head_seq(tx, session_key)?
        .checked_add(1)
        .ok_or_else(|| SessionError::Storage("seq overflow".into()))
}

fn index_event_rows(conn: &Connection, session_key: &str, rows: &[EncodedRow]) {
    // Keep the derived index outside the authoritative commit. One transaction
    // avoids a separate FULL sync for every message in a committed batch.
    if !rows.iter().any(|row| row.fts_body.is_some()) {
        return;
    }
    let index = || -> rusqlite::Result<()> {
        let tx = conn.unchecked_transaction()?;
        let mut insert = tx.prepare(
            "INSERT INTO session_events_fts
             (body, session_id, seq, event_type, created_at)
             SELECT ?1, ?2, ?3, ?4, ?5 WHERE EXISTS (
               SELECT 1 FROM session_events WHERE session_id=?2 AND seq=?3 AND retired_at IS NULL
             )",
        )?;
        for row in rows.iter().filter(|row| row.fts_body.is_some()) {
            insert.execute(params![
                row.fts_body,
                session_key,
                row.seq,
                row.event_type,
                row.created_at
            ])?;
        }
        drop(insert);
        tx.commit()
    };
    if let Err(error) = index() {
        tracing::debug!(%error, "session_events_fts index batch failed; session_search degraded");
    }
}

/// Read through the committing transaction when validating a staged fold.
/// Policy keys use the authenticated host key, including its routing epoch.
pub(crate) fn context_policy_in_txn(
    conn: &Connection,
    session: &str,
) -> Result<SessionContextPolicy, SessionError> {
    let row: Option<(String, u64, u64)> = conn
        .query_row(
            "SELECT mode, version, session_epoch FROM session_context_policy WHERE session_id = ?1",
            [session],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|e| SessionError::Storage(e.to_string()))?;
    let Some((mode, version, session_epoch)) = row else {
        return Ok(SessionContextPolicy::default());
    };
    Ok(SessionContextPolicy {
        mode: serde_json::from_str(&mode).map_err(|e| SessionError::Storage(e.to_string()))?,
        version,
        session_epoch,
    })
}

fn write_context_policy(
    tx: &rusqlite::Transaction<'_>,
    session: &str,
    mode: ContextMode,
    reset: bool,
) -> Result<(), SessionError> {
    let encoded = serde_json::to_string(&mode).map_err(|e| SessionError::Storage(e.to_string()))?;
    tx.execute("INSERT INTO session_context_policy(session_id,mode,version,session_epoch) VALUES (?1,?2,1,?3)
        ON CONFLICT(session_id) DO UPDATE SET mode=excluded.mode, version=version+1, session_epoch=session_epoch+excluded.session_epoch",
        params![session,encoded,reset]).map_err(|e| SessionError::Storage(e.to_string()))?;
    Ok(())
}

fn producer(folds: &[ViewFold]) -> Result<(&str, &str), SessionError> {
    let first = folds.first().ok_or_else(rejected)?;
    let owner = first.record.owner.as_deref().ok_or_else(rejected)?;
    if owner.trim().is_empty()
        || first.producer_version.trim().is_empty()
        || folds.iter().any(|f| {
            f.record.owner.as_deref() != Some(owner) || f.producer_version != first.producer_version
        })
    {
        return Err(rejected());
    }
    Ok((owner, &first.producer_version))
}

fn fold_receipt(
    history: &[ViewFold],
    folds: &[ViewFold],
    request_id: String,
    version: u64,
) -> Result<FoldReceipt, SessionError> {
    Ok(FoldReceipt {
        request_id,
        version,
        ranges: folds.iter().map(|f| f.record.span()).collect(),
        saved: crate::context::compact::fold_ledger::incremental_savings(history, folds)
            .ok_or_else(rejected)?,
    })
}

/// Old manual writes covered a contiguous prefix of the journal. Validate the
/// whole dependency tree before retiring a projection, never individual nodes.
fn finish_legacy_projection(
    conn: &Connection,
    key: &str,
    result: &mut CommittedFolds,
) -> Result<(), SessionError> {
    if result.folds.is_empty() {
        return Ok(());
    }
    let raw = SqliteFoldRecovery {
        conn,
        session_key: key,
    }
    .raw_snapshot()?;
    let mut live = fold_strict(query_rows(conn, key, 0, i64::MAX)?)
        .map_err(SessionError::UndecodableRecord)?;
    include_retired_children(
        &SqliteFoldRecovery {
            conn,
            session_key: key,
        },
        &raw,
        &mut live,
    )?;
    if HydratedSnapshot::legacy_attachment_conflict(raw, &live, &result.folds)? {
        *result = CommittedFolds::default();
        return Ok(());
    }
    // Preserve the incremental accounting invariant for any retained tree.
    let mut offset = 0;
    for receipt in &result.receipts {
        let end = offset + receipt.ranges.len();
        if *receipt
            != fold_receipt(
                &result.folds[..offset],
                &result.folds[offset..end],
                receipt.request_id.clone(),
                receipt.version,
            )?
        {
            return Err(rejected());
        }
        offset = end;
    }
    Ok(())
}

/// The joined marker must still be live at the original physical position.
/// Neither copying its reference nor replaying a marker grants access.
fn load_view_folds(
    conn: &Connection,
    key: &str,
    access: &FoldAccess,
    registry: &PluginRegistry,
    write: Option<&FoldWrite>,
) -> Result<(CommittedFolds, Option<FoldReceipt>), SessionError> {
    let policy_key = access.policy_key();
    let mut result = CommittedFolds::default();
    let mut replay = None;
    let mut pending_legacy = false;
    let mut seen_sealed = false;
    let mut stmt = conn.prepare(
        "SELECT f.request_id,f.input_digest,f.seq,f.payload,f.policy_key,e.seq,f.reference
        FROM session_view_folds f LEFT JOIN session_events e ON e.session_id=f.session_id AND e.seq=f.seq
        AND e.retired_at IS NULL AND e.event_type='view_folds_v1'
        AND json_extract(e.payload_json,'$.type')='view_folds_committed'
        AND json_extract(e.payload_json,'$.reference')=f.reference
        WHERE f.session_id=?1 AND f.epoch=?2 ORDER BY f.seq",
    ).map_err(recovery_sql_error)?;
    let mut rows = stmt
        .query(params![key, access.policy.session_epoch])
        .map_err(recovery_sql_error)?;
    while let Some(row) = rows.next().map_err(recovery_sql_error)? {
        let request: String = row.get(0).map_err(recovery_sql_error)?;
        let retry = write.filter(|w| w.proposal.request_id == request);
        let policy: String = row.get(4).map_err(recovery_sql_error)?;
        let payload: Option<String> = row.get(3).map_err(recovery_sql_error)?;
        let (scope, seal) = policy
            .split_once('|')
            .map_or((policy.as_str(), None), |(scope, seal)| (scope, Some(seal)));
        let valid_hash = |s: &str| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit());
        if !scope
            .strip_prefix(crate::context::fabric::CONTEXT_FINGERPRINT_PREFIX)
            .is_some_and(valid_hash)
            || seal.is_some_and(|s| !valid_hash(s))
        {
            return Err(rejected());
        }
        if scope != policy_key || payload.is_none() {
            if retry.is_some() {
                return Err(rejected());
            }
            continue;
        }
        let seq: u64 = row.get(2).map_err(recovery_sql_error)?;
        if row.get::<_, Option<u64>>(5).map_err(recovery_sql_error)? != Some(seq) {
            return Err(rejected());
        }
        let payload = payload.ok_or_else(rejected)?;
        let (folds, receipt): (Vec<ViewFold>, FoldReceipt) =
            serde_json::from_str(&payload).map_err(|_| rejected())?;
        let (owner, version) = producer(&folds)?;
        let digest: String = row.get(1).map_err(recovery_sql_error)?;
        let reference: String = row.get(6).map_err(recovery_sql_error)?;
        if receipt.version != seq || receipt.request_id != request {
            return Err(rejected());
        }
        if seal.is_some() {
            seen_sealed = true;
            if access.storage_key(owner, version, &reference, &digest, &payload) != policy {
                return Err(rejected());
            }
        } else {
            if seen_sealed {
                return Err(rejected());
            }
            // Before producer namespaces the sole writer was manual compaction
            // with no explicit pins. Check that original fingerprint as well.
            let head = seq.checked_sub(1).ok_or_else(rejected)?;
            if access.input_digest(head, &request, &folds, &Default::default())? != digest {
                return Err(rejected());
            }
        }
        if seal.is_none() {
            // The original unsealed format recorded full-span savings, even
            // for parents. Verify that exact historical accounting convention.
            let (before, after) = crate::context::compact::fold_ledger::proposal_totals(&folds)
                .ok_or_else(rejected)?;
            if receipt.ranges != folds.iter().map(|f| f.record.span()).collect::<Vec<_>>()
                || receipt.saved != before - after
            {
                return Err(rejected());
            }
        }
        // A producer transition is a journal boundary even when the incoming
        // implementation has expired. Never join the two sides of A -> B -> A.
        let switched = !result.folds.is_empty() && producer(&result.folds)? != (owner, version);
        if pending_legacy && (switched || seal.is_some()) {
            finish_legacy_projection(conn, key, &mut result)?;
            pending_legacy = false;
        }
        if switched {
            result = CommittedFolds::default();
        }
        if !access.current_owner(registry, &folds[0])? {
            if retry.is_some() {
                return Err(rejected());
            }
            continue;
        }
        if seal.is_none() {
            pending_legacy = true;
        } else if receipt != fold_receipt(&result.folds, &folds, request, seq)? {
            return Err(rejected());
        }
        if let Some(w) = retry {
            if w.input_digest != digest || w.version != seq {
                return Err(rejected());
            }
            replay = Some(receipt.clone());
        }
        result.folds.extend(folds);
        result.receipts.push(receipt);
    }
    if pending_legacy {
        finish_legacy_projection(conn, key, &mut result)?;
    }
    if let Some(w) = write {
        let proposed = producer(&w.proposal.folds)?;
        if !access.current_owner(registry, &w.proposal.folds[0])? {
            return Err(rejected());
        }
        if !result.folds.is_empty() && producer(&result.folds)? != proposed {
            result = CommittedFolds::default();
        }
        if replay
            .as_ref()
            .is_some_and(|receipt| !result.receipts.contains(receipt))
        {
            return Err(rejected());
        }
    }
    Ok((result, replay))
}

fn validate_view_sources(
    conn: &Connection,
    key: &str,
    access: &FoldAccess,
    committed: &mut CommittedFolds,
    write: Option<&FoldWrite>,
    replay: bool,
) -> Result<(), SessionError> {
    let raw = SqliteFoldRecovery {
        conn,
        session_key: key,
    }
    .raw_snapshot()?;
    if raw.revision.generation != access.revision.generation
        || raw.revision.branch != access.revision.branch
        || (!replay && raw.revision != access.revision)
    {
        return Err(SessionError::FoldChanged);
    }
    let mut live = fold_strict(query_rows(conn, key, 0, i64::MAX)?)
        .map_err(SessionError::UndecodableRecord)?;
    include_retired_children(
        &SqliteFoldRecovery {
            conn,
            session_key: key,
        },
        &raw,
        &mut live,
    )?;
    let pinned = write.map(|w| w.proposal.pinned.clone()).unwrap_or_default();
    HydratedSnapshot::validate_committed(raw, &live, &committed.folds, pinned)?;
    if access.for_model && !committed.receipts.is_empty() {
        collect_model_receipts(conn, key, access, &live, committed)?;
    }
    Ok(())
}

// Walk the already loaded live rows once. Only an authorized fold request
// merits the indexed journal lookup and the private receipt join.
fn collect_model_receipts(
    conn: &Connection,
    key: &str,
    access: &FoldAccess,
    live: &[SessionEventRecord],
    committed: &mut CommittedFolds,
) -> Result<(), SessionError> {
    let visible = committed
        .receipts
        .iter()
        .map(|receipt| (receipt.request_id.as_str(), receipt))
        .collect::<HashMap<_, _>>();
    for request in live {
        let SessionEvent::ToolCallRequested {
            turn_id,
            call_id,
            name,
            ..
        } = &request.event
        else {
            continue;
        };
        if name != "session_compact" {
            continue;
        }
        let dispatch = ReplayDispatch {
            request_seq: request.seq,
            key: ToolExecutionKey {
                turn_id: *turn_id,
                call_id: call_id.clone(),
            },
        };
        let id = tool_request_id(
            access.caller.session_id(),
            access.policy.session_epoch,
            &dispatch,
        );
        let Some(receipt) = visible.get(id.as_str()) else {
            continue;
        };
        let (rows, retired) = read_execution_rows(conn, key, &dispatch.key)?;
        let evidence = ToolExecutionEvidence::from_rows(&rows);
        if evidence.request() != Some(request.seq)
            || evidence.recovery_state(retired)
                != ToolExecutionState::Settled(tool_execution::ToolExecutionSettlement::Succeeded)
        {
            continue;
        }
        let Some(attempt) = compact_attempt(&rows, request.seq) else {
            continue;
        };
        // A successful settlement alone does not prove which side of the
        // marker it landed on, or that only one result was delivered.
        let mut transitions = rows.iter().filter(|row| {
            matches!(
                row.event,
                SessionEvent::ToolExecutionAdmitted { .. }
                    | SessionEvent::ToolExecutionSettled { .. }
                    | SessionEvent::ToolResult { .. }
                    | SessionEvent::ToolError { .. }
                    | SessionEvent::ToolCallDenied { .. }
            )
        });
        let (Some(admission), Some(settlement), Some(delivery), None) = (
            transitions.next(),
            transitions.next(),
            transitions.next(),
            transitions.next(),
        ) else {
            continue;
        };
        if !matches!(admission.event, SessionEvent::ToolExecutionAdmitted { .. })
            || !matches!(settlement.event, SessionEvent::ToolExecutionSettled { .. })
            || !matches!(delivery.event, SessionEvent::ToolResult { .. })
            || !(admission.seq < receipt.version && receipt.version < settlement.seq)
        {
            continue;
        }
        if let Some(metrics) = committed_tool_fold(conn, key, &access.id, &dispatch, attempt)? {
            if metrics.saved == receipt.saved {
                committed
                    .model_receipts
                    .insert(delivery.seq, (dispatch.key, metrics));
            }
        }
    }
    Ok(())
}

fn protected_bash_attempt(rows: &[SessionEventRecord], request_seq: EventSeq) -> bool {
    let requested = rows.iter().any(|row| {
        row.seq == request_seq
            && matches!(&row.event, SessionEvent::ToolCallRequested {name,..} if name=="bash")
    });
    requested
        && rows.iter().any(|row| match &row.event {
            SessionEvent::ToolExecutionAdmitted { attempt, .. } => {
                attempt.target.namespace == crate::capability::backend::TOOL_NAMESPACE
                    && attempt.target.name == "bash"
                    && attempt.input == tool_execution::ToolExecutionInputEvidence::Withheld
                    && attempt.replay.is_none()
            }
            _ => false,
        })
}

// Only a tracked, admitted session_compact call may own a fold. A tool
// argument, an untracked request or a caller-selected request id is not proof.
fn compact_attempt(rows: &[SessionEventRecord], request_seq: EventSeq) -> Option<uuid::Uuid> {
    let request = rows.iter().find(|row| row.seq == request_seq)?;
    if !matches!(&request.event, SessionEvent::ToolCallRequested { name, .. } if name == "session_compact")
    {
        return None;
    }
    rows.iter().find_map(|row| match &row.event {
        SessionEvent::ToolExecutionAdmitted { attempt, .. }
            if attempt.target.namespace == crate::capability::backend::TOOL_NAMESPACE
                && attempt.target.name == "session_compact" =>
        {
            Some(attempt.attempt_id)
        }
        _ => None,
    })
}

fn compact_settlement(
    dispatch: &ReplayDispatch,
    attempt_id: uuid::Uuid,
    at: Timestamp,
) -> SessionEvent {
    SessionEvent::ToolExecutionSettled {
        key: dispatch.key.clone(),
        attempt_id,
        settlement: tool_execution::ToolExecutionSettlement::Succeeded,
        at,
    }
}

fn validate_tool_fold(
    conn: &Connection,
    key: &str,
    write: &FoldWrite,
    receipt: &FoldReceipt,
) -> Result<(), SessionError> {
    let p = &write.proposal;
    let Some(tool) = &p.tool else {
        return Ok(());
    };
    let (rows, retired) = read_execution_rows(conn, key, &tool.dispatch.key)?;
    let evidence = ToolExecutionEvidence::from_rows(&rows);
    if retired
        || evidence.delivered()
        || evidence.request() != Some(tool.dispatch.request_seq)
        || compact_attempt(&rows, tool.dispatch.request_seq) != Some(tool.attempt)
        || evidence.check_transition(&compact_settlement(&tool.dispatch, tool.attempt, 0))
            != Ok(false)
        || tool_request_id(
            p.access.caller.session_id(),
            p.access.policy.session_epoch,
            &tool.dispatch,
        ) != receipt.request_id
        || tool.metrics.saved != receipt.saved
        || tool.metrics.compacted == 0
        || tool.metrics.reference(
            &receipt.request_id,
            tool.attempt,
            receipt.version,
            &write.input_digest,
        ) != write.reference
    {
        return Err(rejected());
    }
    Ok(())
}

// Recover counters only. A retired marker, a deleted payload, another session
// epoch or an unrelated attempt cannot authorize delivery. The marker digest
// binds the counters to the exact durable request and physical commit.
fn committed_tool_fold(
    conn: &Connection,
    key: &str,
    session: &SessionId,
    dispatch: &ReplayDispatch,
    attempt: uuid::Uuid,
) -> Result<Option<ToolFoldMetrics>, SessionError> {
    let session = session.to_key_string();
    let epoch = context_policy_in_txn(conn, &session)?.session_epoch;
    let request = tool_request_id(&session, epoch, dispatch);
    let row = conn.query_row(
        "SELECT f.seq, f.input_digest, f.reference, json_extract(f.payload,'$[1].tool'), json_extract(f.payload,'$[1].saved')
         FROM session_view_folds f JOIN session_events e ON e.session_id=f.session_id AND e.seq=f.seq
         WHERE f.session_id=?1 AND f.epoch=?2 AND f.request_id=?3 AND f.payload IS NOT NULL
           AND f.seq>?4 AND e.retired_at IS NULL AND e.event_type='view_folds_v1'
           AND json_extract(e.payload_json,'$.type')='view_folds_committed'
           AND json_extract(e.payload_json,'$.reference')=f.reference
           AND json_extract(f.payload,'$[1].version')=f.seq AND json_extract(f.payload,'$[1].request_id')=f.request_id",
        params![key, epoch, request, dispatch.request_seq],
        |r| {
            Ok((
                r.get::<_, u64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, u64>(4)?,
            ))
        },
    ).optional().map_err(recovery_sql_error)?;
    let Some((seq, digest, reference, metrics, saved)) = row else {
        return Ok(None);
    };
    let metrics: ToolFoldMetrics = serde_json::from_str(&metrics).map_err(|_| rejected())?;
    if metrics.saved != saved || metrics.reference(&request, attempt, seq, &digest) != reference {
        return Err(rejected());
    }
    Ok(Some(metrics))
}

fn write_view_folds(
    conn: &mut Connection,
    key: &str,
    write: &FoldWrite,
    registry: &PluginRegistry,
    row: &EncodedRow,
) -> Result<FoldOutcome, SessionError> {
    let p = &write.proposal;
    let access = &p.access;
    let tx = begin_event_write(conn)?;
    let settings = context_policy_in_txn(&tx, access.caller.session_id())?;
    let check = || {
        if p.cancel.is_cancelled() {
            return Err(rejected());
        }
        access.check(registry, settings)
    };
    check()?;
    let (mut committed, replay) = load_view_folds(&tx, key, access, registry, Some(write))?;
    let replayed = replay.is_some();
    let receipt = if let Some(receipt) = replay {
        receipt
    } else {
        let receipt = fold_receipt(
            &committed.folds,
            &p.folds,
            p.request_id.clone(),
            write.version,
        )?;
        committed.folds.extend_from_slice(&p.folds);
        receipt
    };
    validate_view_sources(&tx, key, access, &mut committed, Some(write), replayed)?;
    if !replayed {
        let (owner, version) = producer(&p.folds)?;
        validate_tool_fold(&tx, key, write, &receipt)?;
        // Keep the existing pair and receipt fields readable by older clients.
        // The private payload and its producer seal cover the optional counters.
        #[derive(serde::Serialize)]
        struct StoredReceipt<'a> {
            #[serde(flatten)]
            receipt: &'a FoldReceipt,
            #[serde(skip_serializing_if = "Option::is_none")]
            tool: Option<ToolFoldMetrics>,
        }
        let payload = serde_json::to_string(&(
            &p.folds,
            StoredReceipt {
                receipt: &receipt,
                tool: p.tool.as_ref().map(|t| t.metrics),
            },
        ))?;
        let policy_key = access.storage_key(
            owner,
            version,
            &write.reference,
            &write.input_digest,
            &payload,
        );
        insert_event_rows(&tx, key, std::slice::from_ref(row))?;
        tx.execute(
            "INSERT INTO session_view_folds(session_id,epoch,request_id,input_digest,seq,reference,policy_key,payload)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![key, settings.session_epoch, p.request_id, write.input_digest, row.seq, write.reference, policy_key,payload],
        ).map_err(recovery_sql_error)?;
    }
    // A read guard freezes registration, not the grant's wall-clock expiry.
    check()?;
    commit_event_write(tx).map_err(|mut error| {
        if let SessionError::AppendOutcomeUnknown(reason) = &mut error {
            // Reuse replay validation, including the original scope, digest and event binding.
            let visible = load_view_folds(conn, key, access, registry, Some(write))
                .is_ok_and(|(_, found)| found.as_ref() == Some(&receipt));
            reason.push_str(if visible {
                ", fold request visible"
            } else {
                ", fold request unconfirmed"
            });
        }
        error
    })?;
    Ok(FoldOutcome { receipt, replayed })
}

impl SqliteEventStore {
    async fn write_tool_execution(
        &self,
        session_id: &SessionId,
        event: &SessionEvent,
        at: Timestamp,
        confirmation: Option<(&ReplayCandidate, &dyn ReplayContractLease)>,
    ) -> Result<ToolExecutionAppend, SessionError> {
        let key = tool_execution::transition_key(event)
            .ok_or_else(|| tool_execution::refused("expected an admission or a settlement"))?;
        let session_key = session_id_to_string(session_id)?;
        let mut conn = self.conn.lock().await;
        let result = with_synchronous_full(&mut conn, |conn| {
            let tx = begin_event_write(conn)?;
            if let Some((candidate, contract)) = confirmation {
                let now = crate::session::events::now_ms();
                let generation = observation::retire_generation(&tx, &session_key)?;
                if !contract.is_current()
                    || generation != candidate.cut.retirement_generation
                    || observation::head_seq(&tx, &session_key)? != candidate.cut.head
                    || !matches_replay_dispatch(&tx, &session_key, candidate)?
                    || dispatch_cursor(&tx, &session_key, &candidate.dispatch)?
                        .is_some_and(|cursor| cursor.is_live(now, generation))
                    || legacy_cursor(&tx, &session_key, &candidate.dispatch)?
                        .is_some_and(|(cursor, _)| cursor.is_live(now, generation))
                {
                    return Err(tool_execution::refused(
                        "receipt has stale or busy execution evidence",
                    ));
                }
            }
            let (rows, retired) = read_execution_rows(&tx, &session_key, key)?;
            if retired {
                return Err(tool_execution::refused(
                    "same-key execution evidence was retired",
                ));
            }
            let evidence = ToolExecutionEvidence::from_rows(&rows);
            if evidence
                .check_transition(event)
                .map_err(tool_execution::refused)?
            {
                return Ok(ToolExecutionAppend::AlreadyRecorded);
            }
            if let SessionEvent::ToolExecutionAdmitted { attempt, .. } = event {
                let parent = rows.iter().find_map(|row| match &row.event {
                    SessionEvent::ToolExecutionTracked {
                        parent: Some(parent),
                        ..
                    } if parent.turn_id == key.turn_id => Some(parent),
                    _ => None,
                });
                if unresolved_operation(&tx, &session_key, attempt, parent)? {
                    return Ok(ToolExecutionAppend::ReplayBlocked);
                }
            }
            let seq = next_event_seq(&tx, &session_key)?;
            let mut row = encode_event_row(seq, event, at)?;
            let mut envelope: serde_json::Value = serde_json::from_str(&row.payload)?;
            envelope["tool_execution_write_id"] = serde_json::json!(uuid::Uuid::new_v4());
            row.payload = envelope.to_string();
            insert_event_rows(&tx, &session_key, std::slice::from_ref(&row))?;
            match commit_event_write(tx) {
                Ok(()) => Ok(ToolExecutionAppend::Committed(seq)),
                Err(error) => reconcile_tool_execution(conn, &session_key, &row, seq, error),
            }
        })??;
        #[cfg(unix)]
        if !matches!(result, ToolExecutionAppend::AlreadyRecorded) {
            if let Some(wake) = self.recovery_wake.get() {
                wake.request(session_id, true);
            }
        }
        Ok(result)
    }
}

#[async_trait]
impl SessionEventStore for SqliteEventStore {
    fn recovery_store(&self) -> Option<&SqliteEventStore> {
        Some(self)
    }

    async fn committed_folds(&self, access: &FoldAccess) -> Result<CommittedFolds, SessionError> {
        access.verify_sources(self).await?;
        let key = session_id_to_string(&access.id)?;
        let registry = access.registry.read().await;
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(recovery_sql_error)?;
        let settings = context_policy_in_txn(&tx, access.caller.session_id())?;
        access.check(&registry, settings)?;
        let (mut committed, _) = load_view_folds(&tx, &key, access, &registry, None)?;
        validate_view_sources(&tx, &key, access, &mut committed, None, false)?;
        access.check(&registry, settings)?;
        tx.commit().map_err(recovery_sql_error)?;
        Ok(committed)
    }

    async fn context_policy_lease(
        &self,
        caller: &AuthenticatedCaller,
    ) -> Result<(SessionContextPolicy, Arc<CancellationToken>), SessionError> {
        let conn = self.conn.lock().await;
        let settings = context_policy_in_txn(&conn, caller.session_id())?;
        let mut leases = self.policy_leases.lock().unwrap();
        let token = if let Some(token) = leases
            .get(caller.session_id())
            .and_then(std::sync::Weak::upgrade)
        {
            token
        } else {
            // Sweep idle sessions before growing the table, never evict live guards.
            if leases.len() == leases.capacity() {
                leases.retain(|_, weak| weak.strong_count() != 0);
            }
            let token = Arc::new(CancellationToken::new());
            leases.insert(caller.session_id().to_owned(), Arc::downgrade(&token));
            token
        };
        Ok((settings, token))
    }

    async fn context_policy(
        &self,
        caller: &AuthenticatedCaller,
    ) -> Result<SessionContextPolicy, SessionError> {
        #[cfg(test)]
        {
            let pause = {
                let mut state = self.policy_read_pause.lock().unwrap();
                if let Some((left, _, _)) = state.as_mut() {
                    *left -= 1;
                    if *left == 0 {
                        state.take()
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some((_, entered, resume)) = pause {
                entered.notify_one();
                resume.notified().await;
            }
        }
        context_policy_in_txn(&*self.conn.lock().await, caller.session_id())
    }

    async fn set_context_mode(
        &self,
        caller: &AuthenticatedCaller,
        mode: ContextMode,
    ) -> Result<SessionContextPolicy, SessionError> {
        let mut conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| SessionError::Storage(e.to_string()))?;
        write_context_policy(&tx, caller.session_id(), mode, false)?;
        let updated = context_policy_in_txn(&tx, caller.session_id())?;
        self.invalidate_context_policy(caller.session_id());
        tx.commit()
            .map_err(|e| SessionError::Storage(e.to_string()))?;
        Ok(updated)
    }

    async fn append_batch(
        &self,
        session_id: &SessionId,
        first_seq: EventSeq,
        events: &[(SessionEvent, i64)],
        retire: Option<Retire>,
        durability: Durability,
    ) -> Result<(), SessionError> {
        self.append_batch_with_effect(
            session_id,
            first_seq,
            events,
            retire.map(BatchEffect::Retire),
            durability,
        )
        .await
    }

    async fn append_batch_with_effect(
        &self,
        session_id: &SessionId,
        first_seq: EventSeq,
        events: &[(SessionEvent, i64)],
        effect: Option<BatchEffect>,
        durability: Durability,
    ) -> Result<(), SessionError> {
        if events.is_empty() && effect.is_none() {
            return Err(SessionError::Other(
                "append_batch: empty batch with nothing to retire".into(),
            ));
        }
        if let Some(BatchEffect::CommitFolds(write)) = &effect {
            let [(SessionEvent::ViewFoldsCommitted { reference }, at)] = events else {
                return Err(rejected());
            };
            let access = &write.proposal.access;
            if reference != &write.reference
                || session_id != &access.id
                || first_seq != write.version
                || write.outcome.get().is_some()
            {
                return Err(rejected());
            }
            access.verify_sources(self).await?;
            let row = encode_event_row(first_seq, &events[0].0, *at)?;
            let key = session_id_to_string(session_id)?;
            let registry = access.registry.read().await;
            let mut conn = self.conn.lock().await;
            let outcome = with_synchronous_full(&mut conn, |c| {
                write_view_folds(c, &key, write, &registry, &row)
            })??;
            write.outcome.set(outcome).map_err(|_| rejected())?;
            #[cfg(unix)]
            if let Some(wake) = self.recovery_wake.get() {
                wake.request(session_id, false);
            }
            return Ok(());
        }
        if events.iter().any(|(e, _)| {
            matches!(
                e,
                SessionEvent::ViewFoldsCommitted { .. }
                    | SessionEvent::AssistantRunMeta {
                        answer: Some(_),
                        ..
                    }
            )
        }) {
            return Err(rejected());
        }
        let tracked = tool_execution::validate_batch(events)?;
        let session_key = session_id_to_string(session_id)?;
        let mut rows = Vec::with_capacity(events.len());
        for (i, (event, at)) in events.iter().enumerate() {
            let seq = first_seq
                .checked_add(i as u64)
                .ok_or_else(|| SessionError::Storage("seq overflow".into()))?;
            rows.push(encode_event_row(seq, event, *at)?);
        }
        let at = crate::session::events::now_ms();

        // Direct store callers must also persist the tracking fence at FULL.
        let mut conn = self.conn.lock().await;
        if let Some(BatchEffect::Answer(write)) = &effect {
            let run_id = base_stamp(events)?;
            let permit = write.stamp.authority.try_enter(session_id, run_id).await;
            // No suspension between the final account check and transaction completion.
            let guard = if permit.is_some() {
                write.stamp.authority.try_guard().await
            } else {
                None
            };
            if guard.is_some() {
                let (mut event, at) = events[0].clone();
                if let SessionEvent::AssistantRunMeta { answer, .. } = &mut event {
                    *answer = Some(write.stamp.value.clone());
                }
                rows[0] = encode_event_row(first_seq, &event, at)?;
            }
            let result = with_synchronous_full(&mut conn, |c| {
                write_batch(c, session_id, &session_key, &rows, None, at, &tracked)
            })
            .and_then(|result| result);
            // Preserve the attempted row for unknown-outcome reconciliation. A
            // definite refusal leaves the candidate unconsumed for a fresh check.
            if guard.is_some()
                && matches!(&result, Ok(()) | Err(SessionError::AppendOutcomeUnknown(_)))
            {
                let _ = write.included.set(());
            }
            result?;
        } else if durability == Durability::Barrier
            || effect.is_some()
            || !tracked.is_empty()
            || events
                .iter()
                .any(|(event, _)| super::events::requires_receipt(event))
        {
            with_synchronous_full(&mut conn, |c| {
                write_batch(c, session_id, &session_key, &rows, effect, at, &tracked)
            })??;
        } else {
            write_batch(
                &mut conn,
                session_id,
                &session_key,
                &rows,
                effect,
                at,
                &tracked,
            )?;
        }

        #[cfg(unix)]
        if let Some(wake) = self.recovery_wake.get() {
            wake.request(
                session_id,
                events.iter().any(|(e, _)| {
                    matches!(
                        e,
                        SessionEvent::RunFinished { .. }
                            | SessionEvent::ToolResult { .. }
                            | SessionEvent::ToolError { .. }
                    )
                }),
            );
        }
        Ok(())
    }

    async fn unread_outcomes(
        &self,
        user: &str,
        markers: &HashMap<String, MarkerSlice>,
    ) -> Result<HashMap<String, SessionOutcome>, SessionError> {
        activity::unread(&*self.conn.lock().await, user, markers)
    }

    async fn unread_outcome(
        &self,
        user: &str,
        key: &str,
    ) -> Result<Option<SessionOutcome>, SessionError> {
        activity::current(&*self.conn.lock().await, user, key)
    }

    async fn acknowledge_outcome(
        &self,
        user: &str,
        key: &str,
        result: &OutcomeRef,
    ) -> Result<bool, SessionError> {
        let mut conn = self.conn.lock().await;
        let tx = begin_event_write(&mut conn)?;
        let changed = activity::acknowledge(&tx, user, key, result)?;
        commit_event_write(tx)?;
        Ok(changed)
    }

    async fn claim_replay_call(
        &self,
        session_id: &SessionId,
        candidate: &ReplayCandidate,
    ) -> Result<ReplayClaimResult, SessionError> {
        let session_key = session_id_to_string(session_id)?;
        let mut conn = self.conn.lock().await;
        with_synchronous_full(&mut conn, |conn| {
            let tx = begin_event_write(conn)?;
            let generation = observation::retire_generation(&tx, &session_key)?;
            if generation != candidate.cut.retirement_generation
                || observation::head_seq(&tx, &session_key)? != candidate.cut.head
            {
                return Ok(ReplayClaimResult::StaleCut);
            }
            if !matches_replay_dispatch(&tx, &session_key, candidate)? {
                return Ok(ReplayClaimResult::Ineligible);
            }
            // Even a safe descriptor cannot relaunch an already committed fold
            // during the gap between handler return and journal settlement.
            if candidate.tool_name == "session_compact"
                && committed_tool_fold(
                    &tx,
                    &session_key,
                    session_id,
                    &candidate.dispatch,
                    candidate.attempt_id,
                )?
                .is_some()
            {
                return Ok(ReplayClaimResult::Ineligible);
            }
            let now = crate::session::events::now_ms();
            let dispatch = &candidate.dispatch;
            if let Some((cursor, through)) = legacy_cursor(&tx, &session_key, dispatch)? {
                if cursor.is_live(now, generation) {
                    return Ok(ReplayClaimResult::LeaseHeld);
                }
                if dispatch.request_seq <= through && cursor.attempts > 0 {
                    return Ok(ReplayClaimResult::Spent);
                }
            }
            if let Some(cursor) = dispatch_cursor(&tx, &session_key, dispatch)? {
                return Ok(if cursor.is_live(now, generation) {
                    ReplayClaimResult::LeaseHeld
                } else {
                    ReplayClaimResult::Spent
                });
            }
            let lease_until = now
                .checked_add(REPLAY_LEASE_TTL_MS)
                .ok_or_else(|| SessionError::Storage("replay lease expiry overflow".into()))?;
            // The durable cursor UUID identifies this physical attempt, never the logical call.
            let token = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO session_replay_cursors
                 (session_id, request_seq, turn_id, call_id, attempts, state, claim_token,
                  lease_until, claim_generation)
                 VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, ?7, ?8)",
                params![
                    session_key,
                    dispatch.request_seq,
                    dispatch.key.turn_id.to_string(),
                    dispatch.key.call_id,
                    REPLAY_STATE_ACTIVE,
                    token,
                    lease_until,
                    generation
                ],
            )
            .map_err(recovery_sql_error)?;
            commit_event_write(tx)?;
            Ok(ReplayClaimResult::Claimed(Box::new(ReplayClaim {
                session_id: session_id.clone(),
                candidate: candidate.clone(),
                token,
                invocation_taken: false,
                effect_valid_until_ms: None,
            })))
        })?
    }

    async fn validates_replay_claim(&self, claim: &ReplayClaim) -> Result<bool, SessionError> {
        let session_key = session_id_to_string(&claim.session_id)?;
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(recovery_sql_error)?;
        current_claim(&tx, &session_key, claim, crate::session::events::now_ms())
    }

    async fn commit_replay_outcome(
        &self,
        claim: &ReplayClaim,
        event: &SessionEvent,
    ) -> Result<ReplayOutcomeResult, SessionError> {
        let dispatch = &claim.candidate.dispatch;
        if !claim.invocation_taken
            || !matches!(
                event,
                SessionEvent::ToolResult { .. } | SessionEvent::ToolError { .. }
            )
            || tool_execution::call_key(event)
                != Some((dispatch.key.turn_id, dispatch.key.call_id.as_str()))
        {
            return Ok(ReplayOutcomeResult::ClaimLost);
        }
        let session_key = session_id_to_string(&claim.session_id)?;
        let mut conn = self.conn.lock().await;
        let committed = with_synchronous_full(&mut conn, |conn| {
            let tx = begin_event_write(conn)?;
            let now = crate::session::events::now_ms();
            if !current_claim(&tx, &session_key, claim, now)? {
                return Ok(None);
            }
            let seq = next_event_seq(&tx, &session_key)?;
            let row = encode_event_row(seq, event, now)?;
            insert_event_rows(&tx, &session_key, std::slice::from_ref(&row))?;
            if !finish_replay_cursor(
                &tx,
                &session_key,
                dispatch,
                &claim.token,
                REPLAY_STATE_ACTIVE,
                REPLAY_STATE_ANSWERED,
            )? {
                return Err(tool_execution::refused(
                    "replay cursor changed during outcome write",
                ));
            }
            commit_event_write(tx)?;
            Ok(Some((seq, row)))
        })??;
        let Some((seq, row)) = committed else {
            return Ok(ReplayOutcomeResult::ClaimLost);
        };
        index_event_rows(&conn, &session_key, std::slice::from_ref(&row));
        #[cfg(unix)]
        if let Some(wake) = self.recovery_wake.get() {
            wake.request(&claim.session_id, true);
        }
        Ok(ReplayOutcomeResult::Committed { seq })
    }

    async fn append_tool_execution(
        &self,
        session_id: &SessionId,
        event: &SessionEvent,
        at: Timestamp,
    ) -> Result<ToolExecutionAppend, SessionError> {
        self.write_tool_execution(session_id, event, at, None).await
    }

    async fn confirm_replay_effect(
        &self,
        session: &SessionId,
        candidate: &ReplayCandidate,
        contract: &dyn ReplayContractLease,
    ) -> Result<ToolExecutionAppend, SessionError> {
        let at = crate::session::events::now_ms();
        let event = SessionEvent::ToolExecutionSettled {
            key: candidate.dispatch.key.clone(),
            attempt_id: candidate.attempt_id,
            settlement: tool_execution::ToolExecutionSettlement::Succeeded,
            at,
        };
        self.write_tool_execution(session, &event, at, Some((candidate, contract)))
            .await
    }

    async fn load_recovery_events(
        &self,
        session_id: &SessionId,
    ) -> Result<RecoveryEvents, SessionError> {
        let session_key = session_id_to_string(session_id)?;
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(recovery_sql_error)?;
        let events = fold_strict(query_rows(&tx, &session_key, 0, i64::MAX)?)
            .map_err(SessionError::UndecodableRecord)?;
        let retired_tool_executions = read_retired_tool_executions(&tx, &session_key)?;
        let cut = RecoveryCut {
            head: observation::head_seq(&tx, &session_key)?,
            retirement_generation: observation::retire_generation(&tx, &session_key)?,
        };
        let history_gap = !continuity::export::history_complete(
            &tx,
            &session_key,
            cut.head,
            cut.retirement_generation,
        )
        .unwrap_or(false);
        tx.commit().map_err(recovery_sql_error)?;
        Ok(RecoveryEvents {
            history_gap,
            events,
            cut: Some(cut),
            retired_tool_executions,
        })
    }

    async fn append_tool_execution_repair(
        &self,
        session_id: &SessionId,
        request_seq: EventSeq,
        generation: Option<RetireGeneration>,
        expected: ToolExecutionState,
        event: &SessionEvent,
        at: Timestamp,
    ) -> Result<RepairWrite, SessionError> {
        let (turn_id, call_id) = match event {
            SessionEvent::ToolError {
                turn_id, call_id, ..
            } => (turn_id, call_id),
            SessionEvent::ToolResult {
                turn_id,
                call_id,
                output,
                ..
            } if output.value == serde_json::json!({"status":"verified"})
                && output.metadata == Default::default() =>
            {
                (turn_id, call_id)
            }
            _ => return Err(tool_execution::refused("invalid recovery answer")),
        };
        let dispatch = ReplayDispatch {
            request_seq,
            key: ToolExecutionKey {
                turn_id: *turn_id,
                call_id: call_id.clone(),
            },
        };
        let session_key = session_id_to_string(session_id)?;
        let mut conn = self.conn.lock().await;
        let (result, written) = with_synchronous_full(&mut conn, |conn| {
            let tx = begin_event_write(conn)?;
            let current_generation = observation::retire_generation(&tx, &session_key)?;
            if generation.is_some_and(|generation| generation != current_generation) {
                return Err(tool_execution::refused("session retired before repair"));
            }
            let now = crate::session::events::now_ms();
            let (rows, retired) = read_execution_rows(&tx, &session_key, &dispatch.key)?;
            let evidence = ToolExecutionEvidence::from_rows(&rows);
            if evidence.delivered() {
                return Ok((RepairWrite::AlreadyAnswered, vec![]));
            }
            if matches!(event, SessionEvent::ToolResult { .. })
                && (retired || !protected_bash_attempt(&rows, request_seq))
            {
                return Err(tool_execution::refused(
                    "native receipt requires a protected Bash admission",
                ));
            }
            if evidence.request() != Some(request_seq)
                || evidence.recovery_state(retired) != expected
            {
                return Err(tool_execution::refused(
                    "recovery evidence changed before repair",
                ));
            }
            if legacy_cursor(&tx, &session_key, &dispatch)?
                .is_some_and(|(cursor, _)| cursor.is_live(now, current_generation))
            {
                return Ok((RepairWrite::Deferred, vec![]));
            }
            if let Some(cursor) = dispatch_cursor(&tx, &session_key, &dispatch)? {
                if cursor.is_live(now, current_generation) {
                    return Ok((RepairWrite::Deferred, vec![]));
                }
                if !finish_replay_cursor(
                    &tx,
                    &session_key,
                    &dispatch,
                    &cursor.token,
                    &cursor.state,
                    REPLAY_STATE_ANSWERED,
                )? {
                    return Err(tool_execution::refused(
                        "replay cursor changed during repair write",
                    ));
                }
            }
            let seq = next_event_seq(&tx, &session_key)?;
            if !retired {
                if let Some(attempt) = compact_attempt(&rows, request_seq) {
                    if let Some(metrics) =
                        committed_tool_fold(&tx, &session_key, session_id, &dispatch, attempt)?
                    {
                        let settlement = compact_settlement(&dispatch, attempt, at);
                        let settled = evidence
                            .check_transition(&settlement)
                            .map_err(tool_execution::refused)?;
                        let answer =
                            super::boundary_repair::compact_result(&dispatch.key, metrics, at)?;
                        let mut records = Vec::with_capacity(2);
                        let mut encoded = Vec::with_capacity(2);
                        for event in (!settled).then_some(settlement).into_iter().chain([answer]) {
                            let seq = seq + records.len() as u64;
                            encoded.push(encode_event_row(seq, &event, at)?);
                            records.push(SessionEventRecord {
                                seq,
                                event,
                                created_at_ms: at,
                            });
                        }
                        insert_event_rows(&tx, &session_key, &encoded)?;
                        commit_event_write(tx)?;
                        return Ok((RepairWrite::RecoveredFold(records), encoded));
                    }
                }
            }
            let row = encode_event_row(seq, event, at)?;
            insert_event_rows(&tx, &session_key, std::slice::from_ref(&row))?;
            commit_event_write(tx)?;
            Ok((RepairWrite::Appended(seq), vec![row]))
        })??;
        if !written.is_empty() {
            index_event_rows(&conn, &session_key, &written);
            #[cfg(unix)]
            if let Some(wake) = self.recovery_wake.get() {
                wake.request(session_id, true);
            }
        }
        Ok(result)
    }

    async fn load_all_events(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<SessionEventRecord>, SessionError> {
        self.load_events_range(session_id, None, None).await
    }

    async fn load_events_range(
        &self,
        session_id: &SessionId,
        from: Option<EventSeq>,
        to: Option<EventSeq>,
    ) -> Result<Vec<SessionEventRecord>, SessionError> {
        let session_key = session_id_to_string(session_id)?;
        // An out-of-range `from` (> i64::MAX) must not silently fall back to 0,
        // which would widen the lower bound and return events earlier than requested.
        // Saturate to i64::MAX so an overflowing lower bound matches no rows instead.
        let from_val = i64::try_from(from.unwrap_or(0)).unwrap_or(i64::MAX);
        let to_val = to.and_then(|v| i64::try_from(v).ok()).unwrap_or(i64::MAX);

        let conn = self.conn.lock().await;
        fold_strict(query_rows(&conn, &session_key, from_val, to_val)?)
            .map_err(SessionError::UndecodableRecord)
    }

    async fn load_seed_receipt_events(
        &self,
        session_id: &SessionId,
        through: EventSeq,
    ) -> Result<Vec<SessionEventRecord>, SessionError> {
        let session_key = session_id_to_string(session_id)?;
        let through = i64::try_from(through).unwrap_or(i64::MAX);
        let conn = self.conn.lock().await;
        let mut stmt = conn
            .prepare(
                "SELECT seq, payload_json, created_at FROM session_events
                 WHERE session_id = ?1 AND seq <= ?2
                   AND event_type IN ('seed_provenance', 'user_message')
                 ORDER BY seq ASC",
            )
            .map_err(recovery_sql_error)?;
        fold_strict(query_decoded_rows(
            &mut stmt,
            params![session_key, through],
        )?)
        .map_err(SessionError::UndecodableRecord)
    }

    async fn seed_source_run_id(
        &self,
        session_id: &SessionId,
        turn: uuid::Uuid,
        user_seq: EventSeq,
    ) -> Result<Option<String>, SessionError> {
        let session_key = session_id_to_string(session_id)?;
        let seq = i64::try_from(user_seq).unwrap_or(i64::MAX);
        let conn = self.conn.lock().await;
        // A marker can be written even when its seed append fails. Start with
        // the target's exact preceding marker, then find the earliest real
        // attachment row bound to that receipt within the same durable prefix.
        // Retiring an event does not release a receipt already claimed by it.
        conn.query_row(
            "WITH receipt(run_id) AS (
                 SELECT json_extract(payload_json, '$.source_run_id') FROM session_events
                 WHERE session_id = ?1 AND seq < ?2
                   AND event_type = 'seed_provenance' AND json_extract(payload_json, '$.turn_id') = ?3
                 ORDER BY seq DESC LIMIT 1
             ), owner(seq, turn_id) AS (
                 SELECT user.seq, user.turn_id FROM receipt
                 JOIN session_events AS seed ON seed.session_id = ?1
                   AND seed.event_type = 'seed_provenance'
                   AND json_extract(seed.payload_json, '$.source_run_id') = receipt.run_id
                 JOIN session_events AS user ON user.session_id = seed.session_id
                   AND user.turn_id = json_extract(seed.payload_json, '$.turn_id')
                   AND user.event_type = 'user_message'
                   AND user.seq > seed.seq AND user.seq <= ?2
                 WHERE receipt.run_id <> ''
                   AND COALESCE(json_extract(user.payload_json, '$.synthetic'), 0) = 0
                   AND json_array_length(user.payload_json, '$.content.blocks') > 0
                   AND NOT EXISTS (
                       SELECT 1 FROM session_events AS later
                       WHERE later.session_id = seed.session_id
                         AND later.event_type = 'seed_provenance'
                         AND json_extract(later.payload_json, '$.turn_id') = user.turn_id
                         AND later.seq > seed.seq AND later.seq < user.seq
                   )
                 ORDER BY user.seq LIMIT 1
             )
             SELECT receipt.run_id FROM receipt, owner WHERE owner.seq = ?2 AND owner.turn_id = ?3",
            params![session_key, seq, turn.to_string()],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(recovery_sql_error)
    }

    async fn read_run_observation(
        &self,
        session_id: &SessionId,
        after: Option<RunObservationCut>,
    ) -> Result<RunObservation, SessionError> {
        let session_key = session_id_to_string(session_id)?;
        #[cfg(test)]
        if let Ok(pause) = OBSERVATION_PAUSE.try_with(Clone::clone) {
            pause.wait().await;
            pause.wait().await;
        }
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(recovery_sql_error)?;
        let observation = observation::read(&tx, &session_key, after)?;
        tx.commit().map_err(recovery_sql_error)?;
        Ok(observation)
    }

    async fn with_fold_recovery(
        &self,
        session_id: &SessionId,
        read: &mut FoldRecoveryReader<'_>,
    ) -> Result<(), SessionError> {
        let session_key = session_id_to_string(session_id)?;
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(recovery_sql_error)?;
        read(&SqliteFoldRecovery {
            conn: &tx,
            session_key: &session_key,
        })?;
        tx.commit().map_err(recovery_sql_error)
    }

    async fn load_rows(&self, session_id: &SessionId) -> Result<Vec<DecodedRow>, SessionError> {
        let session_key = session_id_to_string(session_id)?;
        let conn = self.conn.lock().await;
        query_rows(&conn, &session_key, 0, i64::MAX)
    }

    async fn retire_record(
        &self,
        session_id: &SessionId,
        seq: EventSeq,
    ) -> Result<bool, SessionError> {
        let session_key = session_id_to_string(session_id)?;
        let seq_i64 = i64::try_from(seq)
            .map_err(|_| SessionError::Storage(format!("seq {seq} exceeds i64::MAX")))?;
        let at = crate::session::events::now_ms();

        let mut conn = self.conn.lock().await;
        with_synchronous_full(&mut conn, |conn| {
            // `retired_at IS NULL` is what makes a second call answer `false`
            // instead of re-stamping the row. The retire and its generation bump
            // share one transaction: a claim that read the pre-fix generation
            // must fail, and a partial failure must not leave one without the
            // other.
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| SessionError::Storage(format!("retire_record BEGIN failed: {e}")))?;
            #[cfg(unix)]
            let invalidation =
                continuity::revocation::before(&tx, &session_key, false, Some((seq, seq)))?;
            let changed = tx
                .execute(
                    "UPDATE session_events SET retired_at = ?1
                 WHERE session_id = ?2 AND seq = ?3 AND retired_at IS NULL",
                    params![at, session_key, seq_i64],
                )
                .map_err(|e| SessionError::Storage(format!("retire_record failed: {e}")))?;
            let erased = tx
                .execute(
                    "DELETE FROM session_events_fts WHERE session_id=?1 AND seq=?2",
                    params![session_key, seq_i64],
                )
                .map_err(recovery_sql_error)?;
            if changed > 0 || erased > 0 {
                invalidate_summaries(&tx, &session_key, seq, at)?;
                bump_retire_generation(&tx, &session_key)
                    .map_err(|e| SessionError::Storage(e.to_string()))?;
                continuity::record_batch(&tx, &session_key, None).map_err(recovery_sql_error)?;
            }
            tx.commit()
                .map_err(|e| SessionError::Storage(format!("retire_record COMMIT failed: {e}")))?;
            finish_retirement(
                conn,
                session_id,
                &session_key,
                (changed > 0 || erased > 0).then_some((seq, seq)),
                #[cfg(unix)]
                invalidation,
            )?;
            Ok(changed == 1)
        })?
    }

    async fn recent_routing_events(
        &self,
        id: &SessionId,
        limit: u32,
    ) -> Result<Vec<SessionEventRecord>, SessionError> {
        let key = session_id_to_string(id)?;
        let conn = self.conn.lock().await;
        let mut stmt = conn
            .prepare_cached(
                "SELECT seq, payload_json, created_at FROM session_events
                 WHERE session_id = ?1 AND retired_at IS NULL
                   AND event_type IN ('user_message', 'assistant_message', 'run_started')
                 ORDER BY seq DESC LIMIT ?2",
            )
            .map_err(recovery_sql_error)?;
        fold_strict(query_decoded_rows(&mut stmt, params![key, limit])?)
            .map_err(SessionError::UndecodableRecord)
    }

    async fn last_run_envelope(
        &self,
        id: &SessionId,
    ) -> Result<Option<crate::session::events::RunEnvelopeSnapshot>, SessionError> {
        let key = session_id_to_string(id)?;
        let conn = self.conn.lock().await;
        // Match the live-run partial index. A legacy marker deliberately clears the hint.
        let mut stmt = conn
            .prepare_cached(
                "SELECT seq, payload_json, created_at FROM session_events
             WHERE session_id = ?1 AND retired_at IS NULL
               AND event_type IN ('run_started', 'run_finished') AND event_type = 'run_started'
             ORDER BY seq DESC LIMIT 1",
            )
            .map_err(recovery_sql_error)?;
        let rows = fold_strict(query_decoded_rows(&mut stmt, params![key])?)
            .map_err(SessionError::UndecodableRecord)?;
        Ok(rows
            .into_iter()
            .next()
            .and_then(|record| match record.event {
                SessionEvent::RunStarted { envelope, .. } => envelope,
                _ => None,
            }))
    }

    async fn load_head_seq(&self, session_id: &SessionId) -> Result<EventSeq, SessionError> {
        let session_key = session_id_to_string(session_id)?;
        let conn = self.conn.lock().await;
        observation::head_seq(&conn, &session_key)
    }

    async fn load_tool_call_effective_input(
        &self,
        session_id: &SessionId,
        call_id: &str,
    ) -> Result<Option<EffectiveInputRecord>, SessionError> {
        let session_key = session_id_to_string(session_id)?;
        let mut conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| SessionError::Storage(format!("effective input BEGIN failed: {e}")))?;
        let found = replay_effective_input(&tx, &session_key, call_id)?;
        tx.commit()
            .map_err(|e| SessionError::Storage(format!("effective input COMMIT failed: {e}")))?;
        Ok(found)
    }

    async fn load_tool_presentations(
        &self,
        session_id: &SessionId,
        addresses: &[(String, String)],
        max_bytes: usize,
    ) -> Result<ToolPresentations, SessionError> {
        let session_key = session_id_to_string(session_id)?;
        let addresses = serde_json::to_string(addresses)
            .map_err(|error| SessionError::Storage(error.to_string()))?;
        let max_bytes =
            i64::try_from(max_bytes).map_err(|error| SessionError::Storage(error.to_string()))?;
        let conn = self.conn.lock().await;
        let mut query = conn.prepare(&format!(r#"
            WITH wanted AS (
                SELECT DISTINCT json_extract(value, '$[0]') AS run_id,
                       json_extract(value, '$[1]') AS call_id FROM json_each(?2)
            )
            SELECT wanted.run_id, wanted.call_id,
                   COUNT(*) = 1 AND json_extract(payload_json, '$.output.metadata.presentation') IS NULL,
                   CASE WHEN COUNT(*) = 1
                        AND length(CAST(json_extract(payload_json, '$.output.metadata.presentation') AS BLOB)) <= ?3
                        THEN json_extract(payload_json, '$.output.metadata.presentation') END
            FROM session_events AS result JOIN wanted
              ON wanted.call_id = json_extract(payload_json, '$.call_id')
             AND wanted.run_id = {TOOL_RESULT_RUN}
            WHERE result.session_id = ?1 AND result.event_type = 'tool_result' AND result.retired_at IS NULL
            GROUP BY wanted.run_id, wanted.call_id
            "#)).map_err(|error| SessionError::Storage(error.to_string()))?;
        let rows = query
            .query_map(params![session_key, addresses, max_bytes], |row| {
                let absent: bool = row.get(2)?;
                let body: Option<String> = row.get(3)?;
                let presentation = if absent {
                    StoredToolPresentation::Absent
                } else {
                    body.and_then(|json| serde_json::from_str(&json).ok())
                        .map_or(
                            StoredToolPresentation::Unavailable,
                            StoredToolPresentation::Present,
                        )
                };
                Ok(((row.get(0)?, row.get(1)?), presentation))
            })
            .map_err(|error| SessionError::Storage(error.to_string()))?;
        rows.collect::<Result<_, _>>()
            .map_err(|error| SessionError::Storage(error.to_string()))
    }

    async fn load_run_tool_output(
        &self,
        session_id: &SessionId,
        run_id: &str,
        call_id: &str,
    ) -> Result<Option<serde_json::Value>, SessionError> {
        let session_key = session_id_to_string(session_id)?;
        let conn = self.conn.lock().await;
        // Include retired duplicates in cardinality: the blob namespace has
        // no run id and may already have been overwritten by a later call.
        let body: Option<String> = conn
            .query_row(
                &format!(
                    r#"
            SELECT CASE WHEN COUNT(*) = 1 AND result.retired_at IS NULL AND {TOOL_RESULT_RUN} = ?2
                        THEN payload_json -> '$.output.value' END
            FROM session_events AS result
            WHERE result.session_id = ?1 AND result.event_type IN ('tool_result', 'tool_error')
              AND json_extract(payload_json, '$.call_id') = ?3
        "#
                ),
                params![session_key, run_id, call_id],
                |row| row.get(0),
            )
            .map_err(|error| SessionError::Storage(error.to_string()))?;
        body.map(|body| {
            serde_json::from_str(&body).map_err(|error| SessionError::Storage(error.to_string()))
        })
        .transpose()
    }

    async fn release_replay_claim(&self, claim: &ReplayClaim) -> Result<(), SessionError> {
        let session_key = session_id_to_string(&claim.session_id)?;
        let mut conn = self.conn.lock().await;
        with_synchronous_full(&mut conn, |conn| {
            let tx = begin_event_write(conn)?;
            let dispatch = &claim.candidate.dispatch;
            finish_replay_cursor(
                &tx,
                &session_key,
                dispatch,
                &claim.token,
                REPLAY_STATE_ACTIVE,
                REPLAY_STATE_RELEASED,
            )?;
            commit_event_write(tx)
        })?
    }

    async fn retire_from(
        &self,
        session_id: &SessionId,
        from_seq: EventSeq,
    ) -> Result<usize, SessionError> {
        let session_key = session_id_to_string(session_id)?;
        let at = crate::session::events::now_ms();

        let mut conn = self.conn.lock().await;
        let n = with_synchronous_full(&mut conn, |conn| -> Result<_, SessionError> {
            // The UPDATE and the FTS DELETE in `retire_in_txn` must share one
            // transaction or a partial failure (e.g. disk-full mid-statement)
            // leaves rows marked retired while their content stays in the BM25
            // mirror — exactly the leak this method exists to prevent. Dropping
            // the `Transaction` on the error path rolls back.
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| SessionError::Storage(format!("retire_from BEGIN failed: {e}")))?;
            #[cfg(unix)]
            let invalidation = continuity::revocation::before(
                &tx,
                &session_key,
                from_seq == 1,
                Some((from_seq, u64::MAX)),
            )?;
            let (n, changed) = retire_range(&tx, session_id, &session_key, from_seq, at)?;
            if from_seq == 1 {
                self.invalidate_context_policy(&session_id.to_key_string());
            }
            commit_event_write(tx)
                .map_err(|err| reconcile_retirement(conn, &session_key, changed, err))?;
            finish_retirement(
                conn,
                session_id,
                &session_key,
                Some((from_seq, u64::MAX)),
                #[cfg(unix)]
                invalidation,
            )?;
            Ok(n)
        })??;
        Ok(n)
    }

    async fn is_retired(
        &self,
        session_id: &SessionId,
        seq: EventSeq,
    ) -> Result<bool, SessionError> {
        let session_key = session_id_to_string(session_id)?;
        let seq_i64 = i64::try_from(seq)
            .map_err(|_| SessionError::Storage(format!("seq {seq} exceeds i64::MAX")))?;

        let conn = self.conn.lock().await;
        let retired: Option<bool> = conn
            .query_row(
                "SELECT retired_at IS NOT NULL FROM session_events
                 WHERE session_id = ?1 AND seq = ?2",
                params![session_key, seq_i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| SessionError::Storage(e.to_string()))?;
        // An unknown seq is not retired: the projector's queue can only carry
        // events that were appended, so this is a store the event never
        // reached (tests, alternative store) — nothing to withhold.
        Ok(retired.unwrap_or(false))
    }

    async fn load_retired_run_anchors(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<RetiredRunAnchor>, SessionError> {
        let session_key = session_id_to_string(session_id)?;
        // Same discipline as `load_run_markers`: the IN-list is rendered from
        // the constant the census pins, never spelled inline, and the column
        // is decoded through the same constant — one table, two directions.
        let in_list = RUN_ANCHOR_EVENT_TYPES
            .iter()
            .map(|(t, _)| format!("'{t}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT seq, event_type
             FROM session_events
             WHERE session_id = ?1 AND retired_at IS NOT NULL
               AND event_type IN ({in_list})
             ORDER BY seq ASC"
        );
        let conn = self.conn.lock().await;
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| SessionError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![session_key], |row| {
                let seq: i64 = row.get(0)?;
                let event_type: String = row.get(1)?;
                Ok((seq, event_type))
            })
            .map_err(|e| SessionError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, event_type) = row.map_err(|e| SessionError::Storage(e.to_string()))?;
            let seq = u64::try_from(seq)
                .map_err(|_| SessionError::Storage(format!("stored seq {seq} is negative")))?;
            // The IN-list admits exactly these tags, so a miss here is the
            // constant disagreeing with itself — refuse rather than guess.
            let kind = RUN_ANCHOR_EVENT_TYPES
                .iter()
                .find(|(t, _)| *t == event_type)
                .map(|(_, k)| *k)
                .ok_or_else(|| {
                    SessionError::Storage(format!(
                        "retired anchor row {seq} has event_type {event_type:?}, outside the anchor set"
                    ))
                })?;
            out.push(RetiredRunAnchor { seq, kind });
        }
        Ok(out)
    }

    async fn load_subagent_relations(
        &self,
        child: Option<&SessionId>,
        after: i64,
        limit: usize,
    ) -> Result<Vec<SubagentRelation>, SessionError> {
        let child_json = child
            .map(serde_json::to_value)
            .transpose()?
            .map(|v| v.to_string());
        let conn = self.conn.lock().await;
        let filter = if child.is_some() {
            "AND COALESCE(json_extract(payload_json, '$.child_id.ephemeral_id'),
                 json_extract(payload_json, '$.child_id.subagent_id')) =
                 COALESCE(json_extract(?3, '$.ephemeral_id'), json_extract(?3, '$.subagent_id'))"
        } else {
            ""
        };
        let mut stmt = conn
            .prepare(&format!(
                "SELECT rowid, session_id, seq, payload_json, created_at FROM session_events
             WHERE event_type = 'subagent_spawned' AND rowid > ?1 {filter}
             ORDER BY rowid LIMIT ?2"
            ))
            .map_err(|e| SessionError::Storage(e.to_string()))?;
        let read = |row: &rusqlite::Row<'_>| -> rusqlite::Result<_> {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
            ))
        };
        let limit = limit.min(256);
        let mut out = Vec::new();
        let mut cursor = after;
        while out.len() < limit {
            let page_size = 256i64;
            let rows = if let Some(child_json) = &child_json {
                stmt.query_map(params![cursor, page_size, child_json], read)
            } else {
                stmt.query_map(params![cursor, page_size], read)
            }
            .map_err(|e| SessionError::Storage(e.to_string()))?;
            let mut candidates = 0;
            for row in rows {
                let (row_cursor, parent, seq, payload, created_at_ms) =
                    row.map_err(|e| SessionError::Storage(e.to_string()))?;
                cursor = row_cursor;
                candidates += 1;
                let seq = u64::try_from(seq).map_err(|e| SessionError::Storage(e.to_string()))?;
                let DecodedRow::Event(record) = decode_row(seq, created_at_ms, &payload) else {
                    return Err(SessionError::Storage("unreadable subagent relation".into()));
                };
                let SessionEvent::SubagentSpawned {
                    child_id,
                    attribution,
                    ..
                } = record.event
                else {
                    return Err(SessionError::Storage(
                        "invalid subagent relation type".into(),
                    ));
                };
                // Historical encoders omitted serde defaults in nested keys.
                // The index narrows candidates; decoded identity decides equality.
                if child.is_some_and(|child| *child != child_id) {
                    continue;
                }
                out.push(SubagentRelation {
                    cursor,
                    parent: serde_json::from_str(&parent)?,
                    child: child_id,
                    attribution,
                    created_at_ms,
                });
                if out.len() == limit {
                    break;
                }
            }
            if candidates < page_size {
                break;
            }
        }
        Ok(out)
    }

    async fn load_run_markers(&self) -> Result<Vec<(SessionId, MarkerSlice)>, SessionError> {
        let conn = self.conn.lock().await;
        // The IN-list is rendered from `MARKER_EVENT_TYPES`, never spelled
        // inline: the tags are `event_type_tag` literals this module owns (no
        // user input reaches this string), and the constant is what the
        // equality census against `reduction::is_marker` reads.
        let in_list = MARKER_EVENT_TYPES
            .iter()
            .map(|t| format!("'{t}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT session_id, seq, payload_json, created_at
             FROM session_events
             WHERE event_type IN ({in_list})
               AND retired_at IS NULL
             ORDER BY session_id, seq ASC"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| SessionError::Storage(e.to_string()))?;

        let rows = stmt
            .query_map([], |row| {
                let session_id: String = row.get(0)?;
                let seq: i64 = row.get(1)?;
                let payload: String = row.get(2)?;
                let created_at: i64 = row.get(3)?;
                Ok((session_id, seq, payload, created_at))
            })
            .map_err(|e| SessionError::Storage(e.to_string()))?;

        // Group consecutive rows by session_id. The SQL `ORDER BY
        // session_id, seq` guarantees all of one session's markers are
        // contiguous, so a running group key is enough — no HashMap. Rows
        // are grouped DECODED-PER-ROW and folded per group, so a marker this
        // build cannot read refuses its own session's slice and no other's.
        let mut grouped: Vec<(SessionId, Vec<DecodedRow>)> = Vec::new();
        for row in rows {
            let (session_id_str, seq, payload, created_at) =
                row.map_err(|e| SessionError::Storage(e.to_string()))?;
            let session_id: SessionId = match serde_json::from_str(&session_id_str) {
                Ok(id) => id,
                Err(e) => {
                    tracing::warn!(
                        session_id_str,
                        %e,
                        "load_run_markers: skipping row with unparseable session_id"
                    );
                    continue;
                }
            };
            let seq = u64::try_from(seq)
                .map_err(|_| SessionError::Storage(format!("stored seq {seq} is negative")))?;
            let decoded = decode_row(seq, created_at, &payload);
            match grouped.last_mut() {
                Some((sid, records)) if *sid == session_id => {
                    records.push(decoded);
                }
                _ => grouped.push((session_id, vec![decoded])),
            }
        }
        Ok(grouped
            .into_iter()
            .map(|(sid, rows)| (sid, fold_strict(rows)))
            .collect())
    }

    async fn search_events(
        &self,
        session_id: &SessionId,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SessionEventHit>, SessionError> {
        // Reuse the same FTS5 query hardening as the offloaded-output index.
        let Some(match_expr) = crate::context::retrieval::sanitize_fts_query(query) else {
            return Ok(Vec::new());
        };
        let session_key = session_id_to_string(session_id)?;
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);

        let conn = self.conn.lock().await;
        let mut stmt = conn
            .prepare(
                "SELECT seq, event_type, created_at,
                        snippet(session_events_fts, 0, '', '', ' … ', 14) AS snip
                 FROM session_events_fts
                 WHERE session_events_fts MATCH ?1 AND session_id = ?2
                 ORDER BY bm25(session_events_fts)
                 LIMIT ?3",
            )
            .map_err(|e| SessionError::Storage(e.to_string()))?;

        let rows = stmt
            .query_map(params![match_expr, session_key, limit_i64], |row| {
                let seq: i64 = row.get(0)?;
                let event_type: String = row.get(1)?;
                let created_at: i64 = row.get(2)?;
                let snippet: String = row.get(3)?;
                Ok((seq, event_type, created_at, snippet))
            })
            .map_err(|e| SessionError::Storage(e.to_string()))?;

        let mut hits = Vec::new();
        for row in rows {
            let (seq, event_type, created_at, snippet) =
                row.map_err(|e| SessionError::Storage(e.to_string()))?;
            let seq = u64::try_from(seq)
                .map_err(|_| SessionError::Storage(format!("stored seq {seq} is negative")))?;
            hits.push(SessionEventHit {
                seq,
                event_type,
                created_at_ms: created_at,
                snippet,
            });
        }
        Ok(hits)
    }
}

// ---------------------------------------------------------------------------
// Row-shaping helpers
// ---------------------------------------------------------------------------

/// One session's live rows with `seq` in `[from, to)`, each through
/// [`decode_row`]. The one SELECT behind `load_events_range`, `load_rows` and
/// (via `load_all_events`) every model-facing read; the callers differ only
/// in what they do with a row that did not decode.
fn query_rows(
    conn: &Connection,
    session_key: &str,
    from: i64,
    to: i64,
) -> Result<Vec<DecodedRow>, SessionError> {
    let mut stmt = conn
        .prepare(
            "SELECT seq, payload_json, created_at
             FROM session_events
             WHERE session_id = ?1 AND seq >= ?2 AND seq < ?3
               AND retired_at IS NULL
             ORDER BY seq ASC",
        )
        .map_err(|e| SessionError::Storage(e.to_string()))?;

    query_decoded_rows(&mut stmt, params![session_key, from, to])
}

fn query_decoded_rows(
    stmt: &mut rusqlite::Statement<'_>,
    params: impl rusqlite::Params,
) -> Result<Vec<DecodedRow>, SessionError> {
    let rows = stmt
        .query_map(params, |row| {
            let seq: i64 = row.get(0)?;
            let payload: String = row.get(1)?;
            let created_at: i64 = row.get(2)?;
            Ok((seq, payload, created_at))
        })
        .map_err(|e| SessionError::Storage(e.to_string()))?;

    let mut out = Vec::new();
    for row in rows {
        let (seq, payload, created_at) = row.map_err(|e| SessionError::Storage(e.to_string()))?;
        let seq = u64::try_from(seq)
            .map_err(|_| SessionError::Storage(format!("stored seq {seq} is negative")))?;
        out.push(decode_row(seq, created_at, &payload));
    }
    Ok(out)
}

/// Read-only view of one session inside a SQLite transaction.
struct SqliteFoldRecovery<'a> {
    conn: &'a Connection,
    session_key: &'a str,
}

fn checkpoint_span(record: &SessionEventRecord) -> Option<(u64, u64)> {
    let (SessionEvent::CompactionPerformed {
        from_seq, to_seq, ..
    }
    | SessionEvent::FoldRecorded {
        from_seq, to_seq, ..
    }) = &record.event
    else {
        return None;
    };
    (*from_seq <= *to_seq && *to_seq < record.seq).then_some((*from_seq, *to_seq))
}

impl FoldRecoverySnapshot for SqliteFoldRecovery<'_> {
    fn fold_revision(&self, epoch: u64) -> Result<Option<super::RawRevision>, SessionError> {
        let exists: bool = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM session_view_folds WHERE session_id=?1 AND epoch=?2)",
                params![self.session_key, epoch],
                |row| row.get(0),
            )
            .map_err(recovery_sql_error)?;
        exists.then(|| self.revision()).transpose()
    }

    fn raw_snapshot(&self) -> Result<super::RawSnapshot, SessionError> {
        let revision = self.revision()?;
        let reset: u64 = self.conn.query_row(
            "SELECT COALESCE((SELECT through_seq FROM session_raw_resets WHERE session_id=?1), 0)",
            [self.session_key], |row| row.get(0),
        ).map_err(recovery_sql_error)?;
        // Like session_decompress, use Core evidence for both legacy and
        // producer-owned folds. No producer receives a grant from this read.
        let checkpoints: Vec<_> = self
            .fold_records(None)?
            .into_iter()
            .filter(|row| row.seq > reset && checkpoint_span(row).is_some())
            .map(|row| row.event)
            .collect();
        let folds = crate::context::compact::folds::list_folds(&revision.branch, &checkpoints);
        let summaries = folds
            .iter()
            .filter_map(|f| uuid::Uuid::parse_str(&f.summary_ref).ok())
            .collect();
        let mut view = super::RawSnapshot {
            revision,
            events: Vec::new(),
            gaps: Vec::new(),
        };
        // Same witness as verify_retired_rows. The uncorrelated IN builds
        // one set, only if a retired row needs it. Never fetch erased bodies.
        let mut stmt = self
            .conn
            .prepare(
                "SELECT e.seq, e.created_at,
                    CASE WHEN e.retired_at IS NULL OR e.seq IN (
                        SELECT seq FROM session_events_fts WHERE session_id=?1
                    ) THEN e.payload_json END,
                    e.retired_at IS NOT NULL, e.event_type
             FROM session_events e WHERE e.session_id=?1 AND e.seq>?2 ORDER BY e.seq",
            )
            .map_err(recovery_sql_error)?;
        let mut rows = stmt
            .query(params![self.session_key, reset])
            .map_err(recovery_sql_error)?;
        let mut next = reset + 1;
        while let Some(row) = rows.next().map_err(recovery_sql_error)? {
            let seq: u64 = row.get(0).map_err(recovery_sql_error)?;
            if seq > next {
                view.gaps.push((next, seq - 1));
            }
            next = seq + 1;
            let retired: bool = row.get(3).map_err(recovery_sql_error)?;
            let witnessed = !matches!(
                row.get_ref(2).map_err(recovery_sql_error)?,
                rusqlite::types::ValueRef::Null
            );
            if retired {
                let folded = folds.iter().any(|f| f.from_seq <= seq && seq <= f.to_seq);
                if !witnessed || !folded {
                    let kind: String = row.get(4).map_err(recovery_sql_error)?;
                    if witnessed
                        || (folded
                            && matches!(
                                kind.as_str(),
                                "user_message"
                                    | "assistant_message"
                                    | "system_message"
                                    | "tool_call_requested"
                                    | "tool_result"
                                    | "tool_error"
                                    | "tool_call_denied"
                            ))
                    {
                        view.gaps.push((seq, seq));
                    }
                    continue;
                }
            }
            match recovery_record(row) {
                Ok(Some(record))
                    if super::projection::is_raw_original(&record.event, &summaries) =>
                {
                    view.events.push(record)
                }
                Ok(_) => {}
                Err(SessionError::UndecodableRecord(_)) => view.gaps.push((seq, seq)),
                Err(err) => return Err(err),
            }
        }
        view.check_sources();
        Ok(view)
    }

    fn fold_events(&self) -> Result<Vec<SessionEvent>, SessionError> {
        Ok(self
            .fold_records(None)?
            .into_iter()
            .map(|row| row.event)
            .collect())
    }

    fn visit_verified_span(
        &self,
        span: FoldRestoreSpan,
        visit: &mut dyn FnMut(SessionEventRecord) -> std::ops::ControlFlow<()>,
    ) -> Result<FoldSpanStatus, SessionError> {
        if !self.verify_retired_rows(span)? {
            return Ok(FoldSpanStatus::Denied);
        }
        let mut stmt = self
            .conn
            .prepare(
                "SELECT seq, created_at, payload_json, event_type FROM session_events
             WHERE session_id = ?1 AND seq BETWEEN ?2 AND ?3 ORDER BY seq",
            )
            .map_err(recovery_sql_error)?;
        let mut rows = stmt
            .query(params![self.session_key, span.start, span.end])
            .map_err(recovery_sql_error)?;
        // Check physical continuity before decoding. An ignorable event occupies
        // a sequence number but deliberately does not reach the visitor.
        let mut previous = None;
        let mut status = FoldSpanStatus::Empty;
        while let Some(row) = rows.next().map_err(recovery_sql_error)? {
            let seq: i64 = row.get(0).map_err(recovery_sql_error)?;
            if seq != previous.map_or(span.start, |last: i64| last + 1) {
                return Ok(FoldSpanStatus::Denied);
            }
            previous = Some(seq);
            let stored_type: String = row.get(3).map_err(recovery_sql_error)?;
            let record = recovery_record(row)?;
            // A skipped or substituted payload must never erase or invent a child marker.
            let tracked = matches!(
                record.as_ref().map(|r| &r.event),
                Some(SessionEvent::ToolExecutionTracked { .. })
            );
            if tracked != (stored_type == "tool_execution_tracked") {
                return Ok(FoldSpanStatus::Denied);
            }
            if let Some(record) = record {
                status = FoldSpanStatus::Readable;
                if visit(record).is_break() {
                    return Ok(status);
                }
            }
        }
        if previous.is_some_and(|seq| seq != span.end) {
            return Ok(FoldSpanStatus::Denied);
        }
        Ok(status)
    }
}

impl SqliteFoldRecovery<'_> {
    fn revision(&self) -> Result<super::RawRevision, SessionError> {
        let id: SessionId = serde_json::from_str(self.session_key)
            .map_err(|e| SessionError::Storage(e.to_string()))?;
        Ok(super::RawRevision {
            head: observation::head_seq(self.conn, self.session_key)?,
            generation: observation::retire_generation(self.conn, self.session_key)?,
            branch: id.to_key_string(),
        })
    }

    // Normal reads fail on live corruption. Diagnostic repair and cleanup
    // can skip it, but cannot use a damaged row as a recovery witness.
    fn fold_records(
        &self,
        mut repair: Option<&mut Vec<(u64, i64)>>,
    ) -> Result<Vec<SessionEventRecord>, SessionError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT seq, created_at, payload_json, retired_at IS NOT NULL, event_type FROM session_events
             INDEXED BY idx_session_events_session_type
             WHERE session_id = ?1 AND event_type IN ('fold_recorded', 'compaction_performed')
             ORDER BY seq",
            )
            .map_err(recovery_sql_error)?;
        let mut rows = stmt.query([self.session_key]).map_err(recovery_sql_error)?;
        let mut events = Vec::new();
        while let Some(row) = rows.next().map_err(recovery_sql_error)? {
            match recovery_record(row) {
                Ok(Some(record)) => events.push(record),
                Ok(None) => {}
                Err(error @ SessionError::UndecodableRecord(_)) => {
                    if let Some(corrupt) = repair.as_deref_mut() {
                        if row.get::<_, String>(4).map_err(recovery_sql_error)?
                            == "compaction_performed"
                        {
                            corrupt.push((
                                row.get(0).map_err(recovery_sql_error)?,
                                row.get(1).map_err(recovery_sql_error)?,
                            ));
                        }
                    } else if !row.get::<_, bool>(3).map_err(recovery_sql_error)? {
                        return Err(error);
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Ok(events)
    }

    fn verify_retired_rows(&self, span: FoldRestoreSpan) -> Result<bool, SessionError> {
        let bounds = params![self.session_key, span.start, span.end];
        let mut retired_stmt = self
            .conn
            .prepare(
                "SELECT seq FROM session_events
             WHERE session_id = ?1 AND seq BETWEEN ?2 AND ?3 AND retired_at IS NOT NULL
             ORDER BY seq",
            )
            .map_err(recovery_sql_error)?;
        let mut retired = retired_stmt.query(bounds).map_err(recovery_sql_error)?;
        let Some(mut seq) = next_recovery_seq(&mut retired)? else {
            return Ok(true);
        };

        // Through retains the FTS witness; From removes it atomically. Both
        // identity streams belong to this session and snapshot. FTS5 may sort
        // the keys, but it is scanned at most once, not once per retired row.
        let mut witness_stmt = self
            .conn
            .prepare(
                "SELECT seq FROM session_events_fts
             WHERE session_id = ?1 AND seq BETWEEN ?2 AND ?3 ORDER BY seq",
            )
            .map_err(recovery_sql_error)?;
        let mut witnesses = witness_stmt.query(bounds).map_err(recovery_sql_error)?;
        let mut witness = next_recovery_seq(&mut witnesses)?;
        let mut missing_stmt = self
            .conn
            .prepare(
                "SELECT seq, created_at, payload_json FROM session_events
             WHERE session_id = ?1 AND seq = ?2",
            )
            .map_err(recovery_sql_error)?;
        loop {
            while witness.is_some_and(|candidate| candidate < seq) {
                witness = next_recovery_seq(&mut witnesses)?;
            }
            if witness != Some(seq) {
                // Markers never acquire a witness. Read an unwitnessed
                // payload only to distinguish a marker from erased content.
                let mut rows = missing_stmt
                    .query(params![self.session_key, seq])
                    .map_err(recovery_sql_error)?;
                let row = rows.next().map_err(recovery_sql_error)?.ok_or_else(|| {
                    SessionError::Storage(format!(
                        "retired event {seq} missing in recovery snapshot"
                    ))
                })?;
                if recovery_record(row)?
                    .is_some_and(|record| event_content_text(&record.event).is_some())
                {
                    return Ok(false);
                }
            }
            let Some(next) = next_recovery_seq(&mut retired)? else {
                return Ok(true);
            };
            seq = next;
        }
    }
}

fn next_recovery_seq(rows: &mut rusqlite::Rows<'_>) -> Result<Option<i64>, SessionError> {
    rows.next()
        .and_then(|row| row.map(|row| row.get(0)).transpose())
        .map_err(recovery_sql_error)
}

fn recovery_record(row: &rusqlite::Row<'_>) -> Result<Option<SessionEventRecord>, SessionError> {
    let seq: i64 = row.get(0).map_err(recovery_sql_error)?;
    let seq = u64::try_from(seq)
        .map_err(|_| SessionError::Storage(format!("stored seq {seq} is negative")))?;
    let created_at = row.get(1).map_err(recovery_sql_error)?;
    let payload: String = row.get(2).map_err(recovery_sql_error)?;
    match decode_row(seq, created_at, &payload) {
        DecodedRow::Event(record) => Ok(Some(record)),
        DecodedRow::Skipped { seq, kind_tag } => {
            tracing::debug!(seq, kind_tag, "session_events: ignorable row skipped");
            Ok(None)
        }
        DecodedRow::Undecodable(err) => Err(SessionError::UndecodableRecord(err)),
    }
}

fn recovery_sql_error(error: rusqlite::Error) -> SessionError {
    SessionError::Storage(error.to_string())
}

/// Canonical `session_id` column value, independent of `SessionKey`'s display format.
fn session_id_to_string(id: &SessionId) -> Result<String, SessionError> {
    serde_json::to_string(id)
        .map_err(|e| SessionError::Storage(format!("failed to serialize session_id: {e}")))
}

/// Extract the `turn_id` from any `SessionEvent` variant that carries one,
/// so it can be indexed for per-turn replay/trim.
pub(super) const fn extract_turn_id(event: &SessionEvent) -> Option<uuid::Uuid> {
    match event {
        SessionEvent::ToolExecutionTracked { key, .. }
        | SessionEvent::ToolExecutionAdmitted { key, .. }
        | SessionEvent::ToolExecutionSettled { key, .. } => Some(key.turn_id),
        SessionEvent::TurnStarted { turn_id, .. }
        | SessionEvent::ScratchpadReconcile { turn_id, .. }
        | SessionEvent::UserMessage { turn_id, .. }
        | SessionEvent::AssistantMessage { turn_id, .. }
        | SessionEvent::SystemMessage { turn_id, .. }
        | SessionEvent::ToolCallRequested { turn_id, .. }
        | SessionEvent::ToolCallEffectiveInput { turn_id, .. }
        | SessionEvent::ToolCallApproved { turn_id, .. }
        | SessionEvent::ToolCallDenied { turn_id, .. }
        | SessionEvent::ToolCallParked { turn_id, .. }
        | SessionEvent::ToolResult { turn_id, .. }
        | SessionEvent::ToolError { turn_id, .. }
        | SessionEvent::SubagentSpawned { turn_id, .. }
        | SessionEvent::SubagentReturned { turn_id, .. }
        | SessionEvent::AssistantRunMeta { turn_id, .. } => Some(*turn_id),
        SessionEvent::Error { turn_id, .. } => *turn_id,
        SessionEvent::SessionWoken { .. }
        | SessionEvent::SessionForked { .. }
        | SessionEvent::RunStarted { .. }
        | SessionEvent::RunFinished { .. }
        | SessionEvent::RunModelBound { .. }
        | SessionEvent::ResumeAttempted { .. }
        // Marker-class: it names the seed turn it vouches for in its payload
        // but does not belong to the turn (per-turn replay/trim must not
        // treat it as one of the turn's events).
        | SessionEvent::SeedProvenance { .. }
        | SessionEvent::CompactionPerformed { .. }
        | SessionEvent::ViewFoldsCommitted { .. }
        | SessionEvent::FoldRecorded { .. }
        | SessionEvent::EffectClaimPrepared { .. }
        | SessionEvent::EffectClaimClaimed { .. }
        | SessionEvent::EffectClaimInvoking { .. }
        | SessionEvent::EffectClaimTerminal { .. }
        | SessionEvent::ApprovalMemo { .. }
        | SessionEvent::HookMemo { .. } => None,
    }
}

/// The `event_type_tag` of every variant `reduction::is_marker` accepts —
/// the one list `load_run_markers` selects by. Pinned equal by test
/// (`tests::marker_event_types_are_exactly_the_reducers_marker_set`).
pub(crate) const MARKER_EVENT_TYPES: [&str; 3] =
    ["run_started", "run_finished", "resume_attempted"];

/// The `event_type_tag` of each [`RetiredAnchorKind`], in the enum's order —
/// the list `load_retired_run_anchors` selects by and the map it decodes the
/// column with. Pinned against `event_type_tag` over the real variants by
/// `tests::retired_anchor_event_types_are_the_two_anchor_kinds_tags`.
pub(crate) const RUN_ANCHOR_EVENT_TYPES: [(&str, RetiredAnchorKind); 2] = [
    ("run_started", RetiredAnchorKind::RunStarted),
    ("assistant_run_meta", RetiredAnchorKind::RunMeta),
];

/// Static discriminant string for the `event_type` column.
///
/// Kept as a `&'static str` to avoid per-append allocation and to give the
/// storage layer a stable taxonomy independent of serde rename decisions.
// rust-doctor-disable-next-line high-cyclomatic-complexity
pub(crate) const fn event_type_tag(event: &SessionEvent) -> &'static str {
    match event {
        SessionEvent::SessionWoken { .. } => "session_woken",
        SessionEvent::RunStarted { .. } => "run_started",
        SessionEvent::RunFinished { .. } => "run_finished",
        SessionEvent::RunModelBound { .. } => "run_model_bound",
        SessionEvent::ResumeAttempted { .. } => "resume_attempted",
        SessionEvent::SeedProvenance { .. } => "seed_provenance",
        SessionEvent::TurnStarted { .. } => "turn_started",
        SessionEvent::ScratchpadReconcile { .. } => "scratchpad_reconcile",
        SessionEvent::UserMessage { .. } => "user_message",
        SessionEvent::AssistantMessage { .. } => "assistant_message",
        SessionEvent::AssistantRunMeta { .. } => "assistant_run_meta",
        SessionEvent::SystemMessage { .. } => "system_message",
        SessionEvent::ToolCallRequested { .. } => "tool_call_requested",
        SessionEvent::ToolCallEffectiveInput { .. } => "tool_call_effective_input",
        SessionEvent::ToolCallApproved { .. } => "tool_call_approved",
        SessionEvent::ToolCallDenied { .. } => "tool_call_denied",
        SessionEvent::ToolCallParked { .. } => "tool_call_parked",
        SessionEvent::ToolExecutionTracked { .. } => "tool_execution_tracked",
        SessionEvent::ToolExecutionAdmitted { .. } => "tool_execution_admitted",
        SessionEvent::ToolExecutionSettled { .. } => "tool_execution_settled",
        SessionEvent::ToolResult { .. } => "tool_result",
        SessionEvent::ToolError { .. } => "tool_error",
        SessionEvent::SubagentSpawned { .. } => "subagent_spawned",
        SessionEvent::SubagentReturned { .. } => "subagent_returned",
        SessionEvent::CompactionPerformed { .. } => "compaction_performed",
        SessionEvent::ViewFoldsCommitted { .. } => "view_folds_v1",
        SessionEvent::FoldRecorded { .. } => "fold_recorded",
        SessionEvent::SessionForked { .. } => "session_forked",
        SessionEvent::Error { .. } => "error",
        SessionEvent::EffectClaimPrepared { .. } => "effect_claim_prepared",
        SessionEvent::EffectClaimClaimed { .. } => "effect_claim_claimed",
        SessionEvent::EffectClaimInvoking { .. } => "effect_claim_invoking",
        SessionEvent::EffectClaimTerminal { .. } => "effect_claim_terminal",
        SessionEvent::ApprovalMemo { .. } => "approval_memo",
        SessionEvent::HookMemo { .. } => "hook_memo",
    }
}

// ---------------------------------------------------------------------------
// FTS body extraction
// ---------------------------------------------------------------------------

/// Max characters mirrored into the FTS body for a single event. Tool results
/// can be large; capping keeps the index lean while preserving enough text for
/// a meaningful BM25 match and snippet.
const MAX_FTS_BODY_CHARS: usize = 8_000;

/// Extract the searchable text for an event, or `None` for pure control events
/// (turn / run / session / llm markers, approvals, budget ticks) that carry no
/// content worth indexing.
///
/// This is mechanical field extraction — not semantic classification — so it
/// stays on the right side of R7 (LLM sovereignty): the model decides what is
/// relevant via its query; we only surface the raw text it can match against.
/// The shared classification of the untrimmed body used for indexing,
/// retirement eligibility, and verbatim fold restoration.
pub(crate) enum EventContent<'a> {
    Text(&'a str),
    Json(&'a serde_json::Value),
    ToolCall {
        name: &'a str,
        input: &'a serde_json::Value,
    },
}

impl EventContent<'_> {
    /// Stream the verbatim body, using compact JSON for structured values.
    pub(crate) fn write_to(&self, out: &mut impl std::io::Write) -> serde_json::Result<()> {
        match self {
            Self::Text(text) => out
                .write_all(text.as_bytes())
                .map_err(serde_json::Error::io),
            Self::Json(value) => serde_json::to_writer(out, value),
            Self::ToolCall { name, input } => {
                write!(out, "{name} ").map_err(serde_json::Error::io)?;
                serde_json::to_writer(out, input)
            }
        }
    }
}

pub(crate) fn event_content_text(event: &SessionEvent) -> Option<(&'static str, EventContent<'_>)> {
    use EventContent::{Json, Text, ToolCall};
    let labelled = match event {
        SessionEvent::UserMessage { content, .. } => ("user", Text(&content.text)),
        SessionEvent::AssistantMessage { content, .. } => ("assistant", Text(&content.text)),
        SessionEvent::SystemMessage { content, .. } => ("system", Text(content)),
        SessionEvent::ToolCallRequested { name, input, .. } => {
            ("tool_call", ToolCall { name, input })
        }
        SessionEvent::ToolResult { output, .. } => (
            "tool_result",
            match &output.value {
                serde_json::Value::String(text) => Text(text),
                value => Json(value),
            },
        ),
        SessionEvent::ToolError { error, .. } => ("tool_error", Text(error)),
        SessionEvent::ToolCallDenied { reason, .. } => ("tool_denied", Text(reason)),
        SessionEvent::SubagentReturned { summary, .. } => ("subagent", Text(summary)),
        SessionEvent::Error { message, .. } => ("error", Text(message)),
        _ => return None,
    };
    match labelled.1 {
        Text(text) if text.trim().is_empty() => None,
        _ => Some(labelled),
    }
}

pub(super) fn render_event_text(event: &SessionEvent) -> Option<String> {
    let (_, body) = event_content_text(event)?;
    if let EventContent::Text(text) = body {
        return Some(cap_chars(text.trim(), MAX_FTS_BODY_CHARS));
    }
    let mut rendered = Vec::new();
    body.write_to(&mut rendered).ok()?;
    let raw = std::str::from_utf8(&rendered).ok()?;
    Some(cap_chars(raw.trim(), MAX_FTS_BODY_CHARS))
}

/// UTF-8-safe truncation to at most `max` characters (project rule P7).
fn cap_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((byte_idx, _)) => s.get(..byte_idx).unwrap_or(s).to_string(),
        None => s.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Process-wide accessor
// ---------------------------------------------------------------------------

/// Every production reader of [`global_session_event_store`], and what an
/// uninstalled handle reads as THERE — one row per file, the second column
/// taken from the code at that site.
///
/// Not a hand-list: the table this replaces named four readers while the
/// tree held more than twice that many files that do, this one included.
/// The first column is pinned to the tree by
/// `the_event_store_reader_census_matches_the_tree`, through the same walk
/// `session::service::SESSION_SERVICE_READERS` uses — its scope, and which
/// spellings of a read it sees, are stated on
/// [`crate::utils::source_scan::files_whose_production_code_reads`]. The
/// second column is prose and is NOT pinned; whoever changes a site's `None`
/// arm owes this table the new sentence.
///
/// The census's first version saw only the CALL spelling, and the first
/// version of this doc restated its verdict as a fact — "`session_projector.rs`
/// never read the handle at all". It does: `resolve_events` falls back to it
/// as a function POINTER (`.or_else(global_session_event_store)`), the
/// spelling that census could not see. The row is below; the sentence was
/// the instrument's blind spot written down as the tree's shape (判据 §3).
///
/// `#[cfg(test)]` because the census is its only reader: the table is
/// documentation the tree can contradict, not runtime data.
#[cfg(test)]
pub(crate) const SESSION_EVENT_STORE_READERS: &[(&str, &str)] = &[
    (
        "src/session/continuity/catchup.rs",
        "a committed source remains due for the next scan",
    ),
    (
        "src/session/continuity/export.rs",
        "a source without a run stamp stays unbound",
    ),
    (
        "src/builtin_tools/recall_events.rs",
        "`Ok(empty)` plus a note to the model (\"not available in this deployment\")",
    ),
    (
        "src/builtin_tools/sessions/context_view.rs",
        "`Err` when neither the host fabric nor a session store can serve authorized reads",
    ),
    (
        "src/context/fabric/runtime.rs",
        "session_store returns None without an injected policy store or a global store",
    ),
    (
        "src/context/fabric/tool_admission.rs",
        "current_session_store returns None without an authorized frame store or a global store",
    ),
    (
        "src/diagnostics/mod.rs",
        "`core/projection-holes` and `core/session-log` are registered with `None` and report \
         UNKNOWN (two builder sites)",
    ),
    (
        "src/gateway/continuation_lifecycle.rs",
        "`handoff_block` returns `Ok(None)` after the loop and goal checks pass, skipping \
         the recovery-event check",
    ),
    (
        "src/gateway/execution_engine/run_loop/inner.rs",
        "the legacy `messages`→`session_events` backfill is skipped in silence (the read is \
         paired with the service handle; no `else` arm)",
    ),
    (
        "src/gateway/execution_engine/turn_mode.rs",
        "Auto routes without previous messages or a previous mode hint",
    ),
    (
        "src/gateway/handlers/chat.rs",
        "`chat.history`'s snapshot carries `last_run: None` — \"we did not find out\", never a \
         clean answer",
    ),
    (
        "src/gateway/handlers/observation.rs",
        "run observation answers `unavailable` without projecting an empty snapshot",
    ),
    (
        "src/gateway/handlers/session/db_handlers/activity.rs",
        "Activity omits unread outcomes and acknowledgment returns INTERNAL_ERROR",
    ),
    (
        "src/gateway/handlers/session/db_handlers/query.rs",
        "`sessions.list` leaves every row's `last_run` at `None` — \"we did not find out\"",
    ),
    (
        "src/gateway/handlers/tool_output.rs",
        "`trace.tool_output` answers `SERVICE_UNAVAILABLE` (\"session event log not available\")",
    ),
    (
        "src/gateway/handlers/trace_replay.rs",
        "`trace.by_runs` replays with an empty presentation map — holes show nothing, never \
         \"no diff\"",
    ),
    (
        "src/gateway/handlers/trace_replay/chat_details.rs",
        "`chat.transcript_details` returns statuses and marks presentation bodies as omitted",
    ),
    (
        "src/gateway/handlers/workbench.rs",
        "answer sheets and evidence requests requiring event history are denied",
    ),
    (
        "src/gateway/handlers/workbench/selection.rs",
        "diff selections are denied before disclosure or model delivery",
    ),
    (
        "src/gateway/resume_coordinator/view.rs",
        "without a coordinator or global event store, the recovery view is omitted",
    ),
    (
        "src/gateway/session_projector.rs",
        "`resolve_events` falls back to the handle as a fn pointer when no store is pinned, at \
         two sites: the drain treats every seq as live (`event_retired` → `Ok(false)`, so a \
         retired row still projects); a heal pass puts its claim back and reports `errored`",
    ),
    (
        "src/session/store.rs",
        "`retire_live_events` answers `Ok(0)` — \"retired nothing\", indistinguishable from \
         nothing to retire",
    ),
    (
        "src/tasks/coordination/scheduler/reclaim.rs",
        "the crashed attempt's member-session repair is skipped with no log line; the reclaim \
         to `Pending` itself still happens",
    ),
    (
        "src/teams/dispatcher/schedule/mod.rs",
        "interrupted dispatch cannot recover its original model binding",
    ),
];

/// `ConsumerDecides`, and this handle is the sharper case of the pair in this
/// batch: the production reads produce *different* answers, some of which
/// are reported to the caller as success — see `SESSION_EVENT_STORE_READERS`
/// (above; `#[cfg(test)]`, because the tree is its reader) for each one's
/// reading, and for how that list is kept honest.
///
/// Each arm is individually defensible (all doc-comment their reasoning),
/// which is exactly why no `IndistinguishableDefault { reads_as }` sentence
/// could be written for this slot: there is no single thing a missing handle
/// reads as. This variant records that there is more than one of them.
static GLOBAL_EVENT_STORE: CapabilitySlot<Arc<dyn SessionEventStore>> =
    CapabilitySlot::new("session/event-store", MissingSemantics::ConsumerDecides);

/// Install the process-wide session event store. Called once at daemon boot
/// (`aleph-server start`) so the `session_search` builtin tool can reach the
/// event log without threading dependencies through the `AlephTool` trait.
/// Mirrors [`crate::tools::result_store::set_global_tool_result_store`].
/// Idempotent: a second call is ignored.
#[inline]
pub fn set_global_session_event_store(store: Arc<dyn SessionEventStore>) {
    let _ = GLOBAL_EVENT_STORE.install(store);
}

/// Record that boot reached this slot and had nothing to install.
///
/// The `else` half of [`set_global_session_event_store`]: boot's install is
/// conditional, and without this the readers named in
/// `SESSION_EVENT_STORE_READERS` cannot tell "this deployment has no
/// session-event log" from "boot died before it reached
/// `build_sqlite_session_service`'s call site in `start_server`". Named rather
/// than numbered on purpose — a line coordinate in this file would be a
/// carried number for a file that has no reason to track `start/mod.rs`.
/// `because` is quoted verbatim to an operator.
#[inline]
pub fn decline_global_session_event_store(because: &'static str) {
    GLOBAL_EVENT_STORE.decline(because);
}

/// Fetch the process-wide session event store, if one has been installed.
///
/// ⚠️ `None` says nothing about whether boot reached this slot. Ask
/// `global_session_event_store_slot``().outcome()` for that.
#[inline]
pub fn global_session_event_store() -> Option<Arc<dyn SessionEventStore>> {
    GLOBAL_EVENT_STORE.get().cloned()
}

/// The handle above, type-erased for the roster — see
/// [`crate::spend::global_ledger_slot`] for why this shape.
pub(crate) const fn global_session_event_store_slot() -> &'static dyn SlotStatus {
    &GLOBAL_EVENT_STORE
}

/// Retire every live event at or after `from_seq` in the process-wide event log
/// (`from_seq = 1` clears the session outright). Returns how many events this
/// call newly retired.
///
/// The gateway's `messages` table is only the Panel's read projection: clearing
/// it while the event log survives leaves the model replaying everything the
/// user thought they had deleted. Callers that clear or rewind a conversation
/// must come through here first.
///
/// `Ok(0)` when no store is installed (CLI one-shot, tests) — there is no event
/// log, hence nothing that could still be replayed.
pub async fn retire_live_events(
    session_id: &SessionId,
    from_seq: EventSeq,
) -> Result<usize, SessionError> {
    match global_session_event_store() {
        Some(store) => store.retire_from(session_id, from_seq).await,
        None => Ok(0),
    }
}

/// The process-wide event store used by tests that need the real
/// `retire_live_events` path (the handlers reach the store through the
/// process-wide slot above, so they cannot be handed one).
///
/// A single shared in-memory store: `set_global_session_event_store` only ever
/// honours the first call, so every test must install the SAME instance or the
/// losers would silently observe a store they never wrote to. Tests keep to
/// their own session keys.
#[cfg(test)]
pub(crate) fn install_test_event_store() -> Arc<SqliteEventStore> {
    static TEST_STORE: std::sync::OnceLock<Arc<SqliteEventStore>> = std::sync::OnceLock::new();
    let store = TEST_STORE
        .get_or_init(|| {
            let conn = Connection::open_in_memory().expect("in-memory sqlite");
            migrate_add_session_events(&conn).expect("migrate session_events");
            Arc::new(SqliteEventStore::new(conn))
        })
        .clone();
    set_global_session_event_store(store.clone());
    store
}

// Note (severed-wire-2026-09-05-modules2 session I-3):
// the process-wide accessor `is_event_retired` was deleted — the projector
// reaches the trait method directly on its own `Arc<dyn SessionEventStore>`
// handle (gateway/session_projector.rs:650), so the slot indirection had no
// caller and the doc-cited "consulted by the projector before it writes a
// row" contract was unwired. If a future caller needs the global accessor,
// re-introduce it together with a real call site — the half-wired slot was
// worse than either end state.

/// Test instrument for "this operation is ONE store transaction".
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// A real SQLite store that counts its write entry points, so a test can
    /// assert "one transaction" as a NUMBER instead of trusting the caller.
    ///
    /// The two counted methods are the two ways a caller can change the live
    /// log (`append_batch`, which carries the batch's retire, and the
    /// standalone `retire_from`). `append` is deliberately NOT overridden: the
    /// trait default routes it through `self.append_batch`, so a single-row
    /// write is counted too — every write that reaches this store is a batch
    /// it counted. "One transaction" therefore reads as
    /// `append_batches == 1 && retire_froms == 0`.
    pub(crate) struct CountingStore {
        pub inner: Arc<SqliteEventStore>,
        pub append_batches: AtomicUsize,
        pub retire_froms: AtomicUsize,
    }

    impl CountingStore {
        /// A fresh in-memory store, migrated, with every counter at zero.
        pub(crate) fn in_memory() -> Arc<Self> {
            let conn = Connection::open_in_memory().expect("in-memory sqlite");
            migrate_add_session_events(&conn).expect("migrate session_events");
            Arc::new(Self {
                inner: Arc::new(SqliteEventStore::new(conn)),
                append_batches: AtomicUsize::new(0),
                retire_froms: AtomicUsize::new(0),
            })
        }
    }

    #[async_trait]
    impl SessionEventStore for CountingStore {
        async fn load_subagent_relations(
            &self,
            child: Option<&SessionId>,
            after: i64,
            limit: usize,
        ) -> Result<Vec<SubagentRelation>, SessionError> {
            self.inner
                .load_subagent_relations(child, after, limit)
                .await
        }

        async fn append_batch(
            &self,
            session_id: &SessionId,
            first_seq: EventSeq,
            events: &[(SessionEvent, i64)],
            retire: Option<Retire>,
            durability: Durability,
        ) -> Result<(), SessionError> {
            self.append_batches
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.inner
                .append_batch(session_id, first_seq, events, retire, durability)
                .await
        }

        async fn load_all_events(
            &self,
            session_id: &SessionId,
        ) -> Result<Vec<SessionEventRecord>, SessionError> {
            self.inner.load_all_events(session_id).await
        }

        async fn load_events_range(
            &self,
            session_id: &SessionId,
            from: Option<EventSeq>,
            to: Option<EventSeq>,
        ) -> Result<Vec<SessionEventRecord>, SessionError> {
            self.inner.load_events_range(session_id, from, to).await
        }

        async fn load_seed_receipt_events(
            &self,
            session_id: &SessionId,
            through: EventSeq,
        ) -> Result<Vec<SessionEventRecord>, SessionError> {
            self.inner
                .load_seed_receipt_events(session_id, through)
                .await
        }

        async fn load_head_seq(&self, session_id: &SessionId) -> Result<EventSeq, SessionError> {
            self.inner.load_head_seq(session_id).await
        }

        async fn retire_from(
            &self,
            session_id: &SessionId,
            from_seq: EventSeq,
        ) -> Result<usize, SessionError> {
            self.retire_froms
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.inner.retire_from(session_id, from_seq).await
        }

        async fn is_retired(
            &self,
            session_id: &SessionId,
            seq: EventSeq,
        ) -> Result<bool, SessionError> {
            self.inner.is_retired(session_id, seq).await
        }

        async fn load_retired_run_anchors(
            &self,
            session_id: &SessionId,
        ) -> Result<Vec<RetiredRunAnchor>, SessionError> {
            self.inner.load_retired_run_anchors(session_id).await
        }

        async fn load_run_markers(&self) -> Result<Vec<(SessionId, MarkerSlice)>, SessionError> {
            self.inner.load_run_markers().await
        }

        async fn load_rows(&self, session_id: &SessionId) -> Result<Vec<DecodedRow>, SessionError> {
            self.inner.load_rows(session_id).await
        }

        async fn retire_record(
            &self,
            session_id: &SessionId,
            seq: EventSeq,
        ) -> Result<bool, SessionError> {
            self.inner.retire_record(session_id, seq).await
        }

        async fn search_events(
            &self,
            session_id: &SessionId,
            query: &str,
            limit: usize,
        ) -> Result<Vec<SessionEventHit>, SessionError> {
            self.inner.search_events(session_id, query, limit).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn legacy_recovery_snapshot_has_no_replay_cut() {
        let store = test_support::CountingStore::in_memory();
        let session = SessionId::ephemeral("legacy-recovery-cut");
        let snapshot = store.load_recovery_events(&session).await.unwrap();
        assert!(snapshot.cut.is_none());
        assert!(snapshot.events.is_empty());
    }

    // ========================================================================
    // The process-global handle, as a capability slot
    // ========================================================================

    /// See `session::service::tests::the_accessor_exposes_this_handle_to_the_roster`
    /// for why this asserts through the accessor rather than the static.
    #[test]
    fn the_accessor_exposes_this_handle_to_the_roster() {
        let slot = global_session_event_store_slot();
        assert_eq!(slot.id(), "session/event-store");
        assert!(matches!(slot.missing(), MissingSemantics::ConsumerDecides));
    }

    #[test]
    fn migrate_creates_session_events_table_and_indexes() {
        let conn = Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();

        // Table exists with expected columns in the expected order.
        let columns: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT name FROM pragma_table_info('session_events') ORDER BY cid ASC")
                .unwrap();
            stmt.query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert_eq!(
            columns,
            vec![
                "session_id",
                "seq",
                "turn_id",
                "event_type",
                "payload_json",
                "created_at",
                "retired_at",
            ]
        );

        // Primary key is (session_id, seq).
        let pk_cols: Vec<String> = {
            let mut stmt = conn
                .prepare(
                    "SELECT name FROM pragma_table_info('session_events') \
                     WHERE pk > 0 ORDER BY pk ASC",
                )
                .unwrap();
            stmt.query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        assert_eq!(pk_cols, vec!["session_id", "seq"]);

        // Both secondary indexes exist.
        for idx in [
            "idx_session_events_session_turn",
            "idx_session_events_session_type",
        ] {
            let found: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name=?1",
                    [idx],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(found, 1, "expected index {} to exist", idx);
        }
    }

    #[test]
    fn migrate_is_idempotent() {
        let conn = Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        migrate_add_session_events(&conn).unwrap();
        migrate_add_session_events(&conn).unwrap();

        let table_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master \
                 WHERE type='table' AND name='session_events'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(table_count, 1);
        let cursor_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type='table' AND name='session_replay_cursors'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(cursor_count, 1);
        let gen_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type='table' AND name='session_retire_generations'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(gen_count, 1);
    }

    // -----------------------------------------------------------------------
    // SqliteEventStore tests
    use crate::routing::session_key::SessionKey;
    use crate::session::events::{now_ms, MessageContent, TurnTrigger};

    fn make_store() -> SqliteEventStore {
        let conn = Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        SqliteEventStore::new(conn)
    }

    #[tokio::test]
    async fn policy_leases_release_idle_sessions_and_revoke_live_readers() {
        let store = make_store();
        let caller =
            AuthenticatedCaller::from_host_boundary(sample_session_id().to_key_string()).unwrap();
        let (_, first) = store.context_policy_lease(&caller).await.unwrap();
        let (_, second) = store.context_policy_lease(&caller).await.unwrap();
        for i in 0..128 {
            let other = AuthenticatedCaller::from_host_boundary(
                SessionKey::ephemeral(format!("idle-{i}")).to_key_string(),
            )
            .unwrap();
            drop(store.context_policy_lease(&other).await.unwrap());
        }
        assert!(store.policy_leases.lock().unwrap().len() < 128);
        store.invalidate_context_policy(caller.session_id());
        assert!(first.is_cancelled() && second.is_cancelled());
        assert!(!store
            .context_policy_lease(&caller)
            .await
            .unwrap()
            .1
            .is_cancelled());
    }

    fn sample_session_id() -> SessionId {
        SessionKey::ephemeral("test")
    }

    fn turn_started(tid: uuid::Uuid, at: i64) -> SessionEvent {
        SessionEvent::TurnStarted {
            turn_id: tid,
            trigger: TurnTrigger::UserMessage,
            at,
        }
    }

    fn run_started(run_id: &str, at: i64) -> SessionEvent {
        SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: run_id.to_string(),
            at,
            project_root: None,
            envelope: None,
            telecom_provenance:
                crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        }
    }

    #[tokio::test]
    async fn mode_route_reads_only_the_latest_live_session_marker() {
        let store = make_store();
        let sid = sample_session_id();
        assert!(store.last_run_envelope(&sid).await.unwrap().is_none());
        let mut start = run_started("r", 1);
        if let SessionEvent::RunStarted { envelope, .. } = &mut start {
            *envelope = Some(crate::session::events::RunEnvelopeSnapshot {
                session_mode: Some("code".into()),
                ..Default::default()
            });
        }
        store.append(&sid, 1, &start, 1).await.unwrap();
        store
            .append(&sid, 2, &run_finished("r", 2), 2)
            .await
            .unwrap();
        assert_eq!(
            store
                .last_run_envelope(&sid)
                .await
                .unwrap()
                .unwrap()
                .session_mode
                .as_deref(),
            Some("code")
        );
        assert!(store
            .last_run_envelope(&SessionKey::main("other"))
            .await
            .unwrap()
            .is_none());
        store
            .append(&sid, 3, &run_started("legacy", 3), 3)
            .await
            .unwrap();
        assert!(store.last_run_envelope(&sid).await.unwrap().is_none());
        store.retire_from(&sid, 3).await.unwrap();
        assert!(store.last_run_envelope(&sid).await.unwrap().is_some());
    }

    fn run_finished(run_id: &str, at: i64) -> SessionEvent {
        SessionEvent::RunFinished {
            run_id: run_id.to_string(),
            outcome: crate::session::events::RunOutcome::Completed,
            at,
        }
    }
    fn tool_requested(tid: uuid::Uuid, call_id: &str, at: i64) -> SessionEvent {
        SessionEvent::ToolCallRequested {
            turn_id: tid,
            call_id: call_id.into(),
            name: "safe_tool".into(),
            input: serde_json::json!({"value": 1}),
            identity: Some(crate::tools::descriptor::ToolCallIdentity {
                schema_version: crate::tools::descriptor::SCHEMA_VERSION,
                revision: 1,
                replay_policy: crate::tools::descriptor::ReplayPolicy::Safe,
                replay_contract_fingerprint: None,
            }),
            at,
        }
    }

    #[tokio::test]
    async fn run_observation_tracks_one_prefix_and_rejects_retired_or_missing_records() {
        let store = make_store();
        let sid = sample_session_id();
        let at = now_ms();
        store
            .append(&sid, 1, &run_started("run-1", at), at)
            .await
            .unwrap();
        let RunObservation::Snapshot {
            cut,
            markers,
            truncated,
        } = store.read_run_observation(&sid, None).await.unwrap()
        else {
            panic!("expected an initial run observation");
        };
        assert!(!truncated);
        assert_eq!(cut.head, 1);
        assert_eq!(
            markers.iter().map(|marker| marker.seq).collect::<Vec<_>>(),
            [1]
        );

        store
            .append_batch(
                &sid,
                2,
                &[
                    (turn_started(uuid::Uuid::new_v4(), at), at),
                    (run_finished("run-1", at), at),
                ],
                None,
                Durability::Barrier,
            )
            .await
            .unwrap();
        let RunObservation::Changes { cut: next, markers } =
            store.read_run_observation(&sid, Some(cut)).await.unwrap()
        else {
            panic!("expected changes from the previous cut");
        };
        assert_eq!(next.head, 3);
        assert_eq!(
            markers.iter().map(|marker| marker.seq).collect::<Vec<_>>(),
            [3]
        );
        assert!(matches!(
            store.read_run_observation(&sid, Some(next)).await.unwrap(),
            RunObservation::Changes { cut, markers } if cut == next && markers.is_empty()
        ));

        assert!(store.retire_record(&sid, 1).await.unwrap());
        assert!(matches!(
            store.read_run_observation(&sid, Some(next)).await.unwrap(),
            RunObservation::ResyncRequired
        ));
        let RunObservation::Snapshot {
            cut: refreshed,
            markers,
            ..
        } = store.read_run_observation(&sid, None).await.unwrap()
        else {
            panic!("expected a fresh snapshot after retirement");
        };
        assert_eq!(refreshed.head, next.head);
        assert_ne!(refreshed.retire_generation, next.retire_generation);
        assert_eq!(
            markers.iter().map(|marker| marker.seq).collect::<Vec<_>>(),
            [3]
        );

        store
            .append(&sid, 5, &run_started("run-2", at), at)
            .await
            .unwrap();
        assert!(matches!(
            store
                .read_run_observation(&sid, Some(refreshed))
                .await
                .unwrap(),
            RunObservation::ResyncRequired
        ));
    }

    async fn append_replay_fixture(
        store: &SqliteEventStore,
        sid: &SessionId,
        turn_id: TurnId,
    ) -> ReplayCandidate {
        use crate::tools::descriptor::{ReplayContractFingerprint, ToolCallIdentity};
        let SessionEvent::ToolCallRequested {
            identity: Some(identity),
            ..
        } = tool_requested(turn_id, "reused", now_ms())
        else {
            unreachable!()
        };
        crate::session::replay::fixtures::append_candidate(
            store,
            sid,
            ToolExecutionKey {
                turn_id,
                call_id: "reused".into(),
            },
            "safe_tool",
            // Reuse the transport ID across turns, not the unresolved operation.
            serde_json::json!({"request": turn_id}),
            ToolCallIdentity {
                replay_contract_fingerprint: Some(
                    ReplayContractFingerprint::parse(&format!("v1:{}", "a".repeat(64))).unwrap(),
                ),
                ..identity
            },
        )
        .await
    }

    fn replay_answer(candidate: &ReplayCandidate) -> SessionEvent {
        SessionEvent::ToolError {
            turn_id: candidate.dispatch.key.turn_id,
            call_id: candidate.dispatch.key.call_id.clone(),
            error: "fixture response".into(),
            delivery_unavailable: false,
            at: now_ms(),
        }
    }

    #[tokio::test]
    async fn replay_repair_and_expiry_commit_one_answer() {
        use crate::session::boundary_repair::{repair_and_close_abandoned, repair_boundary};
        use crate::session::reduction::reduce_recovery_run;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("replay.db");
        let conn = Connection::open(&path).unwrap();
        migrate_add_session_events(&conn).unwrap();
        let store = SqliteEventStore::new(conn);
        let other = SqliteEventStore::new(Connection::open(&path).unwrap());
        let sid = sample_session_id();
        let at = now_ms();
        store
            .append(&sid, 1, &run_started("open", at), at)
            .await
            .unwrap();
        let candidate = append_replay_fixture(&store, &sid, uuid::Uuid::new_v4()).await;
        let (winner, competitor) = tokio::join!(
            store.claim_replay_call(&sid, &candidate),
            other.claim_replay_call(&sid, &candidate),
        );
        let mut claim = match (winner.unwrap(), competitor.unwrap()) {
            (ReplayClaimResult::Claimed(claim), ReplayClaimResult::LeaseHeld)
            | (ReplayClaimResult::LeaseHeld, ReplayClaimResult::Claimed(claim)) => claim,
            _ => panic!("exactly one connection may reserve the dispatch"),
        };
        assert!(claim.take_invocation(&sid, &candidate));
        assert!(!claim.take_invocation(&sid, &candidate));
        let report = repair_and_close_abandoned(&other, &sid).await.unwrap();
        assert_eq!(report.deferred, 1);
        assert_eq!(report.closed_run_id, None);
        assert_eq!(other.load_head_seq(&sid).await.unwrap(), candidate.cut.head);
        for event in [
            run_finished("open", at),
            SessionEvent::ResumeAttempted {
                target: 1,
                attempt: 1,
            },
        ] {
            assert!(matches!(
                other.append(&sid, candidate.cut.head + 1, &event, at).await,
                Err(SessionError::ReplayInProgress)
            ));
        }
        let answer = replay_answer(&candidate);
        assert!(other
            .append(&sid, candidate.cut.head + 1, &answer, at)
            .await
            .is_err());
        other
            .conn
            .lock()
            .await
            .execute(
                "UPDATE session_replay_cursors SET lease_until = 0 WHERE request_seq = ?1",
                [candidate.dispatch.request_seq],
            )
            .unwrap();
        let snapshot = other.load_recovery_events(&sid).await.unwrap();
        let reduction = reduce_recovery_run(&snapshot).unwrap();
        let (late, repaired) = tokio::join!(
            store.commit_replay_outcome(&claim, &answer),
            repair_boundary(&other, &sid, &reduction, None),
        );
        assert_eq!(late.unwrap(), ReplayOutcomeResult::ClaimLost);
        assert_eq!(repaired.unwrap().appended, 1);
        assert!(other
            .append(&sid, candidate.cut.head + 2, &answer, at)
            .await
            .is_err());
        drop(other);
        drop(store);
        let reopened = SqliteEventStore::new(Connection::open(&path).unwrap());
        let snapshot = reopened.load_recovery_events(&sid).await.unwrap();
        assert_eq!(
            snapshot
                .events
                .iter()
                .filter(|row| matches!(row.event, SessionEvent::ToolError { .. }))
                .count(),
            1
        );
        let conn = reopened.conn.lock().await;
        let cursor = dispatch_cursor(
            &conn,
            &session_id_to_string(&sid).unwrap(),
            &candidate.dispatch,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            (cursor.attempts, cursor.state.as_str()),
            (1, REPLAY_STATE_ANSWERED)
        );
    }

    #[tokio::test]
    async fn replay_claim_fences_head_retirement_and_mismatched_answer() {
        let store = make_store();
        let sid = sample_session_id();
        let at = now_ms();
        store
            .append(&sid, 1, &run_started("open", at), at)
            .await
            .unwrap();
        let stale = append_replay_fixture(&store, &sid, uuid::Uuid::new_v4()).await;
        let current = append_replay_fixture(&store, &sid, uuid::Uuid::new_v4()).await;
        assert!(matches!(
            store.claim_replay_call(&sid, &stale).await.unwrap(),
            ReplayClaimResult::StaleCut
        ));
        let mut forged = current.clone();
        forged.tool_name = "another_tool".into();
        assert!(matches!(
            store.claim_replay_call(&sid, &forged).await.unwrap(),
            ReplayClaimResult::Ineligible
        ));
        let ReplayClaimResult::Claimed(mut claim) =
            store.claim_replay_call(&sid, &current).await.unwrap()
        else {
            panic!("a later dispatch with a reused call ID remains eligible")
        };
        assert!(!claim.take_invocation(&SessionId::ephemeral("wrong"), &current));
        assert!(!claim.take_invocation(&sid, &stale));
        assert!(claim.take_invocation(&sid, &current));
        assert_eq!(
            store
                .commit_replay_outcome(&claim, &replay_answer(&stale))
                .await
                .unwrap(),
            ReplayOutcomeResult::ClaimLost
        );
        let mut wrong_call = replay_answer(&current);
        if let SessionEvent::ToolError { call_id, .. } = &mut wrong_call {
            *call_id = "unknown".into();
        }
        assert_eq!(
            store
                .commit_replay_outcome(&claim, &wrong_call)
                .await
                .unwrap(),
            ReplayOutcomeResult::ClaimLost
        );
        assert_eq!(store.load_head_seq(&sid).await.unwrap(), current.cut.head);
        store.retire_from(&sid, current.cut.head).await.unwrap();
        assert!(!store.validates_replay_claim(&claim).await.unwrap());
        assert_eq!(
            store
                .commit_replay_outcome(&claim, &replay_answer(&current))
                .await
                .unwrap(),
            ReplayOutcomeResult::ClaimLost
        );
        assert!(matches!(
            store.claim_replay_call(&sid, &current).await.unwrap(),
            ReplayClaimResult::StaleCut
        ));
    }

    #[tokio::test]
    async fn replay_outcome_and_release_are_once_only() {
        let store = make_store();
        let sid = sample_session_id();
        let at = now_ms();
        store
            .append(&sid, 1, &run_started("open", at), at)
            .await
            .unwrap();
        let candidate = append_replay_fixture(&store, &sid, uuid::Uuid::new_v4()).await;
        let ReplayClaimResult::Claimed(mut claim) =
            store.claim_replay_call(&sid, &candidate).await.unwrap()
        else {
            panic!("expected reservation");
        };
        let answer = replay_answer(&candidate);
        assert_eq!(
            store.commit_replay_outcome(&claim, &answer).await.unwrap(),
            ReplayOutcomeResult::ClaimLost
        );
        assert!(claim.take_invocation(&sid, &candidate));
        assert_eq!(
            store.commit_replay_outcome(&claim, &answer).await.unwrap(),
            ReplayOutcomeResult::Committed {
                seq: candidate.cut.head + 1
            }
        );
        assert_eq!(
            store.commit_replay_outcome(&claim, &answer).await.unwrap(),
            ReplayOutcomeResult::ClaimLost
        );
        let next = append_replay_fixture(&store, &sid, uuid::Uuid::new_v4()).await;
        let ReplayClaimResult::Claimed(claim) = store.claim_replay_call(&sid, &next).await.unwrap()
        else {
            panic!("expected a separate reservation after an answered reused ID");
        };
        store.release_replay_claim(&claim).await.unwrap();
        store.release_replay_claim(&claim).await.unwrap();
        assert!(matches!(
            store.claim_replay_call(&sid, &next).await.unwrap(),
            ReplayClaimResult::Spent
        ));
        assert_eq!(store.load_head_seq(&sid).await.unwrap(), next.cut.head);
        let recovery = store.load_recovery_events(&sid).await.unwrap();
        let reduction = crate::session::reduction::reduce_recovery_run(&recovery).unwrap();
        let repaired =
            crate::session::boundary_repair::repair_boundary(&store, &sid, &reduction, None)
                .await
                .unwrap();
        assert_eq!(repaired.appended, 1);
        let conn = store.conn.lock().await;
        let cursor = dispatch_cursor(&conn, &session_id_to_string(&sid).unwrap(), &next.dispatch)
            .unwrap()
            .unwrap();
        assert_eq!(
            (cursor.attempts, cursor.state.as_str()),
            (1, REPLAY_STATE_ANSWERED)
        );
    }

    fn effective_input_marker(
        tid: uuid::Uuid,
        call_id: &str,
        input: serde_json::Value,
        at: i64,
    ) -> SessionEvent {
        SessionEvent::ToolCallEffectiveInput {
            turn_id: tid,
            call_id: call_id.into(),
            input,
            at,
        }
    }

    /// §4.3: the durable post-guardrail input is read back exactly as written,
    /// and a call with no marker reads `None` (unknown, not replay eligible).
    #[tokio::test]
    async fn effective_input_is_durably_readable_and_absent_is_none() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        store
            .append(&sid, 1, &tool_requested(tid, "call-1", at), at)
            .await
            .unwrap();
        store
            .append(
                &sid,
                2,
                &effective_input_marker(tid, "call-1", serde_json::json!({ "cmd": "ls" }), at + 1),
                at + 1,
            )
            .await
            .unwrap();

        let got = store
            .load_tool_call_effective_input(&sid, "call-1")
            .await
            .unwrap()
            .expect("exactly one marker is present");
        assert_eq!(got.turn_id, tid);
        assert_eq!(got.input, serde_json::json!({ "cmd": "ls" }));
        assert_eq!(got.at, at + 1);

        // A different call_id has no marker: unknown.
        assert!(store
            .load_tool_call_effective_input(&sid, "call-absent")
            .await
            .unwrap()
            .is_none());
    }

    /// Two markers for one call make the true input ambiguous: fail closed to
    /// `None` — the call must never be replayed from either input.
    #[tokio::test]
    async fn effective_input_fails_closed_on_multiple_markers() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        store
            .append(&sid, 1, &tool_requested(tid, "call-1", at), at)
            .await
            .unwrap();
        store
            .append(
                &sid,
                2,
                &effective_input_marker(tid, "call-1", serde_json::json!("a"), at + 1),
                at + 1,
            )
            .await
            .unwrap();
        store
            .append(
                &sid,
                3,
                &effective_input_marker(tid, "call-1", serde_json::json!("b"), at + 2),
                at + 2,
            )
            .await
            .unwrap();

        assert!(store
            .load_tool_call_effective_input(&sid, "call-1")
            .await
            .unwrap()
            .is_none());
    }

    /// The marker survives a process restart: written under one connection and
    /// read back under a fresh one over the same file.
    #[tokio::test]
    async fn effective_input_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();

        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            migrate_add_session_events(&conn).unwrap();
            let store = SqliteEventStore::new(conn);
            store
                .append(&sid, 1, &tool_requested(tid, "call-1", at), at)
                .await
                .unwrap();
            store
                .append(
                    &sid,
                    2,
                    &effective_input_marker(tid, "call-1", serde_json::json!({ "v": 7 }), at + 1),
                    at + 1,
                )
                .await
                .unwrap();
        }

        // New connection over the same file = a fresh store instance.
        let conn = rusqlite::Connection::open(&path).unwrap();
        migrate_add_session_events(&conn).unwrap();
        let reopened = SqliteEventStore::new(conn);
        let got = reopened
            .load_tool_call_effective_input(&sid, "call-1")
            .await
            .unwrap()
            .expect("marker must survive a restart");
        assert_eq!(got.input, serde_json::json!({ "v": 7 }));
    }

    /// A claim that will not start an effect can be released: the lease is
    /// freed and the attempt is NOT consumed, so a later claim starts again at
    /// attempt 1 (no budget burned).
    #[tokio::test]
    async fn append_and_load_preserves_order() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        let e1 = turn_started(tid, at);
        let e2 = SessionEvent::UserMessage {
            turn_id: tid,
            content: MessageContent {
                text: "hi".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: at + 1,
            synthetic: false,
            author_user_id: None,
        };

        store.append(&sid, 1, &e1, at).await.unwrap();
        store.append(&sid, 2, &e2, at + 1).await.unwrap();

        let loaded = store.load_all_events(&sid).await.unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].seq, 1);
        assert_eq!(loaded[1].seq, 2);
        assert!(matches!(loaded[0].event, SessionEvent::TurnStarted { .. }));
        assert!(matches!(loaded[1].event, SessionEvent::UserMessage { .. }));
        assert_eq!(loaded[0].created_at_ms, at);
        assert_eq!(loaded[1].created_at_ms, at + 1);
    }

    #[tokio::test]
    async fn load_range_uses_half_open_upper_bound() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        for seq in 1..=4u64 {
            store
                .append(&sid, seq, &turn_started(tid, at), at)
                .await
                .unwrap();
        }

        let events = store
            .load_events_range(&sid, Some(2), Some(4))
            .await
            .unwrap();
        assert_eq!(
            events.iter().map(|event| event.seq).collect::<Vec<_>>(),
            vec![2, 3]
        );
    }

    #[tokio::test]
    async fn duplicate_seq_rejected() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        let e = turn_started(tid, at);

        store.append(&sid, 1, &e, at).await.unwrap();
        let err = store.append(&sid, 1, &e, at).await.unwrap_err();
        assert!(
            matches!(err, SessionError::Storage(_)),
            "expected Storage error on duplicate seq, got {err:?}"
        );
    }

    #[tokio::test]
    async fn view_progress_revision_uses_only_the_current_epoch_and_session() {
        let store = make_store();
        let sid = sample_session_id();
        let at = now_ms();
        store
            .append(&sid, 7, &turn_started(uuid::Uuid::new_v4(), at), at)
            .await
            .unwrap();
        let key = session_id_to_string(&sid).unwrap();
        store.conn.lock().await.execute(
            "INSERT INTO session_view_folds (session_id, epoch, request_id, input_digest, seq, reference, policy_key)
             VALUES (?1, 3, 'request', 'digest', 7, 'reference', 'policy')",
            [&key],
        ).unwrap();
        store
            .with_fold_recovery(&sid, &mut |snapshot| {
                assert!(snapshot.fold_revision(2)?.is_none());
                let revision = snapshot.fold_revision(3)?.unwrap();
                assert_eq!(revision.head, 7);
                assert_eq!(revision.branch, sid.to_key_string());
                assert_eq!(revision.generation, 0);
                Ok(())
            })
            .await
            .unwrap();
        let other = SessionId::ephemeral("different");
        store
            .with_fold_recovery(&other, &mut |snapshot| {
                assert!(snapshot.fold_revision(3)?.is_none());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn head_seq_empty_is_zero() {
        let store = make_store();
        let sid = sample_session_id();
        assert_eq!(store.load_head_seq(&sid).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn head_seq_returns_max() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        let e = turn_started(tid, at);

        store.append(&sid, 1, &e, at).await.unwrap();
        store.append(&sid, 2, &e, at).await.unwrap();
        store.append(&sid, 5, &e, at).await.unwrap();

        assert_eq!(store.load_head_seq(&sid).await.unwrap(), 5);
    }

    #[tokio::test]
    async fn load_run_markers_empty_when_no_markers() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        store
            .append(&sid, 1, &turn_started(tid, at), at)
            .await
            .unwrap();
        let markers = store.load_run_markers().await.unwrap();
        assert!(markers.is_empty());
    }

    #[tokio::test]
    async fn load_run_markers_groups_by_session_in_seq_order() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        // Interleave a non-marker event between two markers.
        store
            .append(&sid, 1, &run_started("r1", at), at)
            .await
            .unwrap();
        store
            .append(&sid, 2, &turn_started(tid, at), at)
            .await
            .unwrap();
        store
            .append(&sid, 3, &run_finished("r1", at + 5), at + 5)
            .await
            .unwrap();
        store
            .append(&sid, 4, &run_started("r2", at + 10), at + 10)
            .await
            .unwrap();

        let markers = store.load_run_markers().await.unwrap();
        assert_eq!(markers.len(), 1, "exactly one session has markers");
        let (got_sid, slice) = &markers[0];
        assert_eq!(*got_sid, sid);
        let records = slice.as_ref().unwrap();
        assert_eq!(records.len(), 3, "3 markers, non-marker excluded");
        assert_eq!(records[0].seq, 1);
        assert_eq!(records[1].seq, 3);
        assert_eq!(records[2].seq, 4);
        assert!(matches!(records[0].event, SessionEvent::RunStarted { .. }));
        assert!(matches!(records[1].event, SessionEvent::RunFinished { .. }));
        assert!(matches!(records[2].event, SessionEvent::RunStarted { .. }));
    }

    #[tokio::test]
    async fn load_run_markers_separates_distinct_sessions() {
        let store = make_store();
        let sid_a = SessionKey::ephemeral("sess-a");
        let sid_b = SessionKey::ephemeral("sess-b");
        let at = now_ms();
        store
            .append(&sid_a, 1, &run_started("ra", at), at)
            .await
            .unwrap();
        store
            .append(&sid_b, 1, &run_started("rb", at), at)
            .await
            .unwrap();
        let markers = store.load_run_markers().await.unwrap();
        assert_eq!(markers.len(), 2);
    }

    /// §5.1: the intent stamp is a marker — the resume ratchet is counted off
    /// the same query the boot scan classifies from, so a stamp the query did
    /// not return would be a stamp that never capped anything.
    #[tokio::test]
    async fn load_run_markers_returns_resume_attempted_as_a_marker() {
        let store = make_store();
        let sid = SessionKey::main("m");
        let at = 1_700_000_000_000;
        store
            .append(&sid, 1, &run_started("r1", at), at)
            .await
            .unwrap();
        store
            .append(
                &sid,
                2,
                &SessionEvent::ResumeAttempted {
                    target: 1,
                    attempt: 1,
                },
                at + 1,
            )
            .await
            .unwrap();
        store
            .append(
                &sid,
                3,
                &SessionEvent::SystemMessage {
                    turn_id: uuid::Uuid::new_v4(),
                    content: "x".into(),
                    at,
                },
                at + 2,
            )
            .await
            .unwrap();
        let groups = store.load_run_markers().await.unwrap();
        let markers = groups[0].1.as_ref().unwrap();
        let seqs: Vec<u64> = markers.iter().map(|r| r.seq).collect();
        assert_eq!(seqs, vec![1, 2]);
        assert!(matches!(
            markers[1].event,
            SessionEvent::ResumeAttempted {
                target: 1,
                attempt: 1
            }
        ));
    }

    /// The SQL IN-list and the reducer's `is_marker` are two spellings of one set.
    #[test]
    fn marker_event_types_are_exactly_the_reducers_marker_set() {
        // ONE sampler for the whole enum: T1's `events::fixtures::sample_of_every_kind()`,
        // whose completeness is pinned against the enum source there. A second
        // sampler here would be the same list twice (criterion #1).
        let all: Vec<SessionEvent> = crate::session::events::fixtures::sample_of_every_kind()
            .into_iter()
            .map(|(_, e)| e)
            .collect();
        let derived: std::collections::BTreeSet<&str> = all
            .iter()
            .filter(|e| crate::session::reduction::is_marker(e))
            .map(|e| event_type_tag(e))
            .collect();
        let declared: std::collections::BTreeSet<&str> =
            MARKER_EVENT_TYPES.iter().copied().collect();
        assert_eq!(derived, declared);
    }

    /// The anchor IN-list is `event_type_tag` over the two variants the
    /// positional join reads — derived through the one sampler, so a renamed
    /// tag cannot leave the retired read selecting nothing.
    #[test]
    fn retired_anchor_event_types_are_the_two_anchor_kinds_tags() {
        let all: Vec<SessionEvent> = crate::session::events::fixtures::sample_of_every_kind()
            .into_iter()
            .map(|(_, e)| e)
            .collect();
        let tag_of = |pick: fn(&SessionEvent) -> bool| -> &'static str {
            let tags: std::collections::BTreeSet<&str> = all
                .iter()
                .filter(|e| pick(e))
                .map(|e| event_type_tag(e))
                .collect();
            assert_eq!(tags.len(), 1, "one variant, one tag: {tags:?}");
            tags.into_iter().next().unwrap()
        };
        let derived = [
            (
                tag_of(|e| matches!(e, SessionEvent::RunStarted { .. })),
                RetiredAnchorKind::RunStarted,
            ),
            (
                tag_of(|e| matches!(e, SessionEvent::AssistantRunMeta { .. })),
                RetiredAnchorKind::RunMeta,
            ),
        ];
        assert_eq!(derived, RUN_ANCHOR_EVENT_TYPES);
    }

    /// The retired read sees ONLY retired rows, only the two anchor kinds, by
    /// kind and position — and a live meta stays invisible to it. This is the
    /// store half of the rewind re-bill pin
    /// (`session_projector::tests::a_rewind_inside_a_billed_run_does_not_bill_it_again`).
    #[tokio::test]
    async fn retired_run_anchors_are_the_retired_openers_and_metas_only() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        let meta = |run: &str| SessionEvent::AssistantRunMeta {
            answer: None,
            turn_id: tid,
            run_id: run.into(),
            author_agent_id: None,
            context_tokens: None,
            context_window: None,
            total_tokens: None,
            cost_usd: None,
            cost_coverage: None,
            model: None,
            model_provider: None,
            at,
        };
        let log = [
            run_started("a", at),
            turn_started(tid, at),
            run_finished("a", at),
            meta("a"),
            run_started("b", at),
            run_finished("b", at),
            meta("b"),
        ];
        for (i, e) in log.iter().enumerate() {
            store.append(&sid, i as EventSeq + 1, e, at).await.unwrap();
        }
        assert!(
            store
                .load_retired_run_anchors(&sid)
                .await
                .unwrap()
                .is_empty(),
            "nothing retired, nothing to see — a live meta is not an anchor here"
        );
        // A rewind that cuts inside run b: rows 6.. retired, the closer
        // appended in the same batch.
        store
            .append_batch(
                &sid,
                8,
                &[(run_finished("b", at), at)],
                Some(Retire::From(6)),
                Durability::Normal,
            )
            .await
            .unwrap();
        assert_eq!(
            store.load_retired_run_anchors(&sid).await.unwrap(),
            vec![RetiredRunAnchor {
                seq: 7,
                kind: RetiredAnchorKind::RunMeta,
            }],
            "run b's retired meta, not its live opener, not the retired closer"
        );
        store.retire_from(&sid, 1).await.unwrap();
        let kinds: Vec<(EventSeq, RetiredAnchorKind)> = store
            .load_retired_run_anchors(&sid)
            .await
            .unwrap()
            .into_iter()
            .map(|a| (a.seq, a.kind))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (1, RetiredAnchorKind::RunStarted),
                (4, RetiredAnchorKind::RunMeta),
                (5, RetiredAnchorKind::RunStarted),
                (7, RetiredAnchorKind::RunMeta),
            ],
            "everything retired: both openers and both metas, in seq order, no turn / finish rows"
        );
    }

    // -----------------------------------------------------------------------
    // FTS5 event search (search_events)
    // -----------------------------------------------------------------------

    fn user_message(tid: uuid::Uuid, text: &str, at: i64) -> SessionEvent {
        SessionEvent::UserMessage {
            turn_id: tid,
            content: MessageContent {
                text: text.to_string(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at,
            synthetic: false,
            author_user_id: None,
        }
    }

    #[tokio::test]
    async fn indexes_and_searches_user_message() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        store
            .append(
                &sid,
                1,
                &user_message(tid, "please refactor the payment refund handler", at),
                at,
            )
            .await
            .unwrap();

        let hits = store
            .search_events(&sid, "payment refund", 5)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "should find the user message");
        assert_eq!(hits[0].seq, 1);
        assert_eq!(hits[0].event_type, "user_message");
        assert!(hits[0].snippet.to_lowercase().contains("payment"));
    }

    #[tokio::test]
    async fn indexes_tool_result_and_error() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        store
            .append(
                &sid,
                1,
                &SessionEvent::ToolResult {
                    turn_id: tid,
                    call_id: "c1".into(),
                    output: crate::session::events::ToolOutput {
                        value: serde_json::json!("compiled crate alephcore successfully"),
                        metadata: Default::default(),
                    },
                    at,
                },
                at,
            )
            .await
            .unwrap();
        store
            .append(
                &sid,
                2,
                &SessionEvent::ToolError {
                    turn_id: tid,
                    call_id: "c2".into(),
                    error: "linker failed: undefined symbol".into(),
                    delivery_unavailable: false,
                    at,
                },
                at,
            )
            .await
            .unwrap();

        let err_hits = store
            .search_events(&sid, "linker undefined symbol", 5)
            .await
            .unwrap();
        assert!(
            err_hits.iter().any(|h| h.event_type == "tool_error"),
            "tool error should be searchable, got {err_hits:?}"
        );

        let ok_hits = store
            .search_events(&sid, "compiled successfully", 5)
            .await
            .unwrap();
        assert!(
            ok_hits.iter().any(|h| h.event_type == "tool_result"),
            "tool result body should be searchable, got {ok_hits:?}"
        );
    }

    #[tokio::test]
    async fn control_events_are_not_indexed() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        // A turn-started marker carries no content worth indexing.
        store
            .append(&sid, 1, &turn_started(tid, at), at)
            .await
            .unwrap();
        let hits = store
            .search_events(&sid, "started trigger turn user message", 5)
            .await
            .unwrap();
        assert!(
            hits.is_empty(),
            "control events must not be indexed, got {hits:?}"
        );
    }

    #[tokio::test]
    async fn search_is_scoped_to_session() {
        let store = make_store();
        let sid_a = SessionKey::ephemeral("scope-a");
        let sid_b = SessionKey::ephemeral("scope-b");
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        store
            .append(&sid_a, 1, &user_message(tid, "alpha kangaroo note", at), at)
            .await
            .unwrap();
        store
            .append(&sid_b, 1, &user_message(tid, "beta kangaroo note", at), at)
            .await
            .unwrap();

        let hits = store.search_events(&sid_a, "kangaroo", 5).await.unwrap();
        assert_eq!(hits.len(), 1, "must only see session A's event");
        assert!(hits[0].snippet.to_lowercase().contains("alpha"));
    }

    // -----------------------------------------------------------------------
    // Soft delete (retire_from)
    // -----------------------------------------------------------------------

    /// Clearing a conversation must make the model forget it: the replay path
    /// (`load_all_events`) has to come back empty even though the append-only
    /// rows are still on disk.
    #[tokio::test]
    async fn retire_from_start_empties_the_replay_but_keeps_the_log() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        store
            .append(
                &sid,
                1,
                &user_message(tid, "remember the passphrase", at),
                at,
            )
            .await
            .unwrap();
        store
            .append(&sid, 2, &turn_started(tid, at), at)
            .await
            .unwrap();

        assert_eq!(store.retire_from(&sid, 1).await.unwrap(), 2);

        assert!(
            store.load_all_events(&sid).await.unwrap().is_empty(),
            "replay must see nothing after a full retire"
        );
        assert!(
            store
                .search_events(&sid, "passphrase", 5)
                .await
                .unwrap()
                .is_empty(),
            "retired content must not stay recallable via BM25 search"
        );

        // The append-only log itself survives (constitution A3).
        let rows: i64 = {
            let conn = store.conn.lock().await;
            conn.query_row("SELECT COUNT(*) FROM session_events", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(rows, 2, "soft delete must not drop rows");
    }

    #[tokio::test]
    async fn raw_view_reset_excludes_old_fold_gaps_but_preserves_new_erasure() {
        let store = make_store();
        let id = sample_session_id();
        for start in [1, 3] {
            store
                .append(
                    &id,
                    start,
                    &user_message(uuid::Uuid::new_v4(), "original", 1),
                    1,
                )
                .await
                .unwrap();
            let raw = crate::session::raw_view::load(&store, &id).await.unwrap();
            assert!(raw.gaps.is_empty());
            assert_eq!(raw.events.len(), 1);
            assert_eq!(raw.events[0].seq, start);
            let marker = SessionEvent::FoldRecorded {
                fold_id: format!("legacy-{start}"),
                from_seq: start,
                to_seq: start,
                summary_ref: uuid::Uuid::new_v4().to_string(),
                strategy: "manual".into(),
                trigger: "manual-command".into(),
                folded_tokens: 8,
                summary_tokens: 1,
                owner: None,
                at: 2,
            };
            store
                .append_batch(
                    &id,
                    start + 1,
                    &[(marker, 2)],
                    Some(Retire::Through {
                        through: start,
                        live: 1,
                    }),
                    Durability::Normal,
                )
                .await
                .unwrap();
            store.retire_record(&id, start).await.unwrap();
            assert_eq!(
                crate::session::raw_view::load(&store, &id)
                    .await
                    .unwrap()
                    .gaps,
                vec![(start, start)]
            );
            store.retire_from(&id, 1).await.unwrap();
            let cleared = crate::session::raw_view::load(&store, &id).await.unwrap();
            assert!(cleared.events.is_empty() && cleared.gaps.is_empty());
            assert_eq!(cleared.revision.head, start + 1);
        }
    }

    #[tokio::test]
    async fn raw_view_corrupt_fold_recovery_allows_diagnostic_repair_and_rollback() {
        for checkpoint_first in [true, false] {
            let store = make_store();
            let id = sample_session_id();
            store
                .insert_raw_row_for_test(&id, 1, "user_message", "{")
                .await;
            let system = |text: &str| SessionEvent::SystemMessage {
                turn_id: uuid::Uuid::new_v4(),
                content: text.into(),
                at: 7,
            };
            store
                .append_batch(
                    &id,
                    2,
                    &[
                        (system("unrelated"), 1),
                        (system("[Context Summary]\nremoved"), 1),
                    ],
                    None,
                    Durability::Normal,
                )
                .await
                .unwrap();
            store
                .insert_raw_row_for_test(&id, 4, "compaction_performed", "{")
                .await;
            store
                .insert_raw_row_for_test(&id, 5, "fold_recorded", "{")
                .await;
            store
                .append_batch(&id, 6, &[(system("retained"), 1)], None, Durability::Normal)
                .await
                .unwrap();
            store
                .insert_raw_row_for_test(&id, 7, "compaction_performed", "{")
                .await;
            assert!(crate::session::raw_view::load(&store, &id).await.is_err());
            store
                .conn
                .lock()
                .await
                .execute_batch(
                    "CREATE TRIGGER reject_repair BEFORE INSERT ON session_retire_generations
                 BEGIN SELECT RAISE(ABORT,'rollback'); END;",
                )
                .unwrap();
            assert!(store.retire_record(&id, 1).await.is_err());
            assert!(!store.is_retired(&id, 1).await.unwrap());
            assert!(!store.is_retired(&id, 3).await.unwrap());
            store
                .conn
                .lock()
                .await
                .execute_batch("DROP TRIGGER reject_repair")
                .unwrap();
            let order = if checkpoint_first {
                [7, 5, 4, 1]
            } else {
                [1, 4, 5, 7]
            };
            for seq in order {
                assert!(store.retire_record(&id, seq).await.unwrap());
            }
            assert!(store.is_retired(&id, 3).await.unwrap());
            let view = crate::session::raw_view::load(&store, &id).await.unwrap();
            assert_eq!(
                view.events.iter().map(|r| r.seq).collect::<Vec<_>>(),
                vec![2, 6]
            );
            assert!(store
                .load_events_range(&id, None, None)
                .await
                .unwrap()
                .iter()
                .all(|r| r.seq == 2 || r.seq == 6));
        }
    }

    #[tokio::test]
    async fn retire_from_keeps_earlier_events() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        for seq in 1..=4u64 {
            store
                .append(&sid, seq, &user_message(tid, &format!("msg {seq}"), at), at)
                .await
                .unwrap();
        }

        assert_eq!(store.retire_from(&sid, 3).await.unwrap(), 2);

        let live = store.load_all_events(&sid).await.unwrap();
        assert_eq!(live.len(), 2);
        assert_eq!(live[0].seq, 1);
        assert_eq!(live[1].seq, 2);
    }

    #[tokio::test]
    async fn retire_from_is_idempotent() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        store
            .append(&sid, 1, &user_message(tid, "hello", at), at)
            .await
            .unwrap();

        assert_eq!(store.retire_from(&sid, 1).await.unwrap(), 1);
        assert_eq!(
            store.retire_from(&sid, 1).await.unwrap(),
            0,
            "retiring the same range twice must be a no-op"
        );
        assert!(store.load_all_events(&sid).await.unwrap().is_empty());
    }

    /// Retired rows keep their seq, so the next append must land *past* them —
    /// reusing a retired seq would collide on the `(session_id, seq)` PK.
    #[tokio::test]
    async fn head_seq_ignores_retirement_so_appends_do_not_collide() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        store
            .append(&sid, 1, &user_message(tid, "before clear", at), at)
            .await
            .unwrap();
        store.retire_from(&sid, 1).await.unwrap();

        assert_eq!(store.load_head_seq(&sid).await.unwrap(), 1);

        store
            .append(&sid, 2, &user_message(tid, "after clear", at), at)
            .await
            .unwrap();
        let live = store.load_all_events(&sid).await.unwrap();
        assert_eq!(live.len(), 1, "only the post-clear event is live");
        assert_eq!(live[0].seq, 2);
    }

    /// `Retire::Through` has no standalone method: it is reached only as the
    /// `retire` argument of `append_batch`, so a retire-only batch is how the
    /// head-side bound is driven here. `live` is the count the caller expects
    /// to retire; a mismatch is the rollback pinned below, so every caller of
    /// this helper states the count it read.
    async fn retire_through_batch(
        store: &SqliteEventStore,
        sid: &SessionId,
        through: EventSeq,
        live: usize,
    ) {
        let next = store.load_head_seq(sid).await.unwrap() + 1;
        store
            .append_batch(
                sid,
                next,
                &[],
                Some(Retire::Through { through, live }),
                Durability::Normal,
            )
            .await
            .unwrap();
    }

    /// F25: a head-side retire that finds fewer live rows than its caller
    /// read — here because a tail-side clear landed in between — rolls the
    /// WHOLE batch back. The row it would have appended (the summary, in
    /// production) is not in the log, and the rows the clear left live are
    /// still live. Asserted as effects on the log (criterion #4).
    #[tokio::test]
    async fn retire_through_rolls_back_when_the_span_shrank_under_it() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        for (seq, text) in [(1u64, "one"), (2, "two"), (3, "three")] {
            store
                .append(&sid, seq, &user_message(tid, text, at), at)
                .await
                .unwrap();
        }
        // The caller read seqs 1..=2 as the span; then a clear erased from 2.
        store.retire_from(&sid, 2).await.unwrap();

        let err = store
            .append_batch(
                &sid,
                4,
                &[(user_message(tid, "summary of one and two", at), at)],
                Some(Retire::Through {
                    through: 2,
                    live: 2,
                }),
                Durability::Normal,
            )
            .await
            .expect_err("a span that shrank must not be retired");
        assert!(
            matches!(
                err,
                SessionError::RetireSpanChanged {
                    expected: 2,
                    found: 1
                }
            ),
            "{err:?}"
        );

        let live = store.load_all_events(&sid).await.unwrap();
        assert_eq!(
            live.iter().map(|r| r.seq).collect::<Vec<_>>(),
            vec![1],
            "nothing appended, and seq 1 was not retired by the rolled-back batch"
        );
        assert_eq!(store.load_head_seq(&sid).await.unwrap(), 3);
    }

    /// The control for the rollback above: a tail-side clear PAST the span
    /// leaves the count intact, so the head-side retire commits.
    #[tokio::test]
    async fn retire_through_commits_when_only_the_tail_past_it_changed() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        for (seq, text) in [(1u64, "one"), (2, "two"), (3, "three")] {
            store
                .append(&sid, seq, &user_message(tid, text, at), at)
                .await
                .unwrap();
        }
        store.retire_from(&sid, 3).await.unwrap();

        store
            .append_batch(
                &sid,
                4,
                &[(user_message(tid, "summary", at), at)],
                Some(Retire::Through {
                    through: 2,
                    live: 2,
                }),
                Durability::Normal,
            )
            .await
            .expect("the summarized span is intact");
        let live = store.load_all_events(&sid).await.unwrap();
        assert_eq!(live.iter().map(|r| r.seq).collect::<Vec<_>>(), vec![4]);
    }

    /// `retired_at` of one row, read off the private connection.
    async fn retired_at(store: &SqliteEventStore, sid: &SessionId, seq: EventSeq) -> Option<i64> {
        let conn = store.conn.lock().await;
        conn.query_row(
            "SELECT retired_at FROM session_events WHERE session_id = ?1 AND seq = ?2",
            params![session_id_to_string(sid).unwrap(), seq as i64],
            |row| row.get::<_, Option<i64>>(0),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn answer_sheet_history_pin_excludes_rewind_and_rejects_old_cut() {
        let store = make_store();
        let sid = sample_session_id();
        let at = now_ms();
        store
            .append(
                &sid,
                1,
                &user_message(uuid::Uuid::new_v4(), "answer", at),
                at,
            )
            .await
            .unwrap();
        let cut = store.load_recovery_events(&sid).await.unwrap().cut.unwrap();
        let sheet = HistoryPin::Retirement(cut.retirement_generation);
        let evidence = HistoryPin::Recovery(cut);
        let pin = store.try_pin_history(&sid, sheet).unwrap();
        assert!(store.conn.try_lock().is_err());
        assert!(store.try_pin_history(&sid, evidence).is_none());
        assert!(store.try_pin_history_page(&sid, evidence).is_none());
        drop(pin);
        let pin = store.try_pin_history(&sid, evidence).unwrap();
        assert!(store.conn.try_lock().is_err());
        drop(pin);
        store
            .append(
                &sid,
                2,
                &user_message(uuid::Uuid::new_v4(), "later", at),
                at,
            )
            .await
            .unwrap();
        assert!(store.try_pin_history(&sid, sheet).is_some());
        assert!(store.try_pin_history(&sid, evidence).is_none());
        let (pin, current) = store.try_pin_history_page(&sid, evidence).unwrap();
        assert!(current == sheet);
        assert!(store.conn.try_lock().is_err());
        drop(pin);
        let fresh = store.load_recovery_events(&sid).await.unwrap().cut.unwrap();
        let latest = HistoryPin::Recovery(fresh);
        assert!(store.try_pin_history(&sid, latest).is_some());
        assert_eq!(store.retire_from(&sid, 2).await.unwrap(), 1);
        assert!(store.try_pin_history(&sid, sheet).is_none());
        assert!(store.try_pin_history(&sid, latest).is_none());
        assert!(store.try_pin_history_page(&sid, latest).is_none());
    }

    #[tokio::test]
    async fn retire_through_drops_the_prefix_and_keeps_the_tail() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        for (seq, text) in [(1u64, "oldest"), (2, "middle"), (3, "newest")] {
            store
                .append(&sid, seq, &user_message(tid, text, at), at)
                .await
                .unwrap();
        }

        retire_through_batch(&store, &sid, 2, 2).await;

        let live = store.load_all_events(&sid).await.unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].seq, 3, "only the tail survives the head retirement");
        assert!(retired_at(&store, &sid, 1).await.is_some());
        assert!(
            retired_at(&store, &sid, 2).await.is_some(),
            "the bound is inclusive"
        );
        assert!(retired_at(&store, &sid, 3).await.is_none());

        // Idempotent, exactly like its `retire_from` mirror: an already-retired
        // row keeps its ORIGINAL retirement timestamp. Pinned with a sentinel
        // rather than by counting, since a batch reports no count — and a
        // sentinel is not vacuous when the two calls share a millisecond.
        {
            let conn = store.conn.lock().await;
            conn.execute(
                "UPDATE session_events SET retired_at = 4242 WHERE session_id = ?1 AND seq = 1",
                params![session_id_to_string(&sid).unwrap()],
            )
            .unwrap();
        }
        // Zero live rows remain at or below the bound, so zero is the count.
        retire_through_batch(&store, &sid, 2, 0).await;
        assert_eq!(
            retired_at(&store, &sid, 1).await,
            Some(4242),
            "retiring the same range twice must not re-stamp the rows"
        );
        assert_eq!(store.load_all_events(&sid).await.unwrap().len(), 1);
        // Seq allocation is unaffected — the rows are still there.
        assert_eq!(store.load_head_seq(&sid).await.unwrap(), 3);
    }

    #[tokio::test]
    async fn retire_through_keeps_the_search_index_unlike_clear() {
        // The one deliberate asymmetry between the two `Retire` arms:
        // `chat.clear` must erase content from the BM25 mirror, compaction
        // must NOT — the turns leave the live prompt but stay recallable.
        // Losing this makes the "compaction is not a net loss" contract false.
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        store
            .append(&sid, 1, &user_message(tid, "peregrine falcon", at), at)
            .await
            .unwrap();
        store
            .append(&sid, 2, &user_message(tid, "kept turn", at), at)
            .await
            .unwrap();

        retire_through_batch(&store, &sid, 1, 1).await;
        assert_eq!(store.load_all_events(&sid).await.unwrap().len(), 1);
        assert!(
            !store
                .search_events(&sid, "peregrine", 5)
                .await
                .unwrap()
                .is_empty(),
            "compacted content must remain searchable"
        );

        // Contrast: `retire_from` (clear/rewind) DOES purge the mirror.
        store.retire_from(&sid, 1).await.unwrap();
        assert!(
            store
                .search_events(&sid, "peregrine", 5)
                .await
                .unwrap()
                .is_empty(),
            "cleared content must not remain searchable"
        );
    }

    #[tokio::test]
    async fn retire_through_does_not_touch_other_sessions() {
        let store = make_store();
        let sid_a = SessionKey::ephemeral("keep-a");
        let sid_b = SessionKey::ephemeral("compact-b");
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        store
            .append(&sid_a, 1, &user_message(tid, "a", at), at)
            .await
            .unwrap();
        store
            .append(&sid_b, 1, &user_message(tid, "b", at), at)
            .await
            .unwrap();

        retire_through_batch(&store, &sid_b, 1, 1).await;

        assert_eq!(store.load_all_events(&sid_a).await.unwrap().len(), 1);
        assert!(store.load_all_events(&sid_b).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn retire_does_not_touch_other_sessions() {
        let store = make_store();
        let sid_a = SessionKey::ephemeral("keep-a");
        let sid_b = SessionKey::ephemeral("clear-b");
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        store
            .append(&sid_a, 1, &user_message(tid, "a", at), at)
            .await
            .unwrap();
        store
            .append(&sid_b, 1, &user_message(tid, "b", at), at)
            .await
            .unwrap();

        store.retire_from(&sid_b, 1).await.unwrap();

        assert_eq!(store.load_all_events(&sid_a).await.unwrap().len(), 1);
        assert!(store.load_all_events(&sid_b).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn retired_run_markers_are_not_resumed() {
        let store = make_store();
        let sid = sample_session_id();
        let at = now_ms();
        store
            .append(&sid, 1, &run_started("r1", at), at)
            .await
            .unwrap();

        store.retire_from(&sid, 1).await.unwrap();

        assert!(
            store.load_run_markers().await.unwrap().is_empty(),
            "a cleared session must not look like an interrupted run"
        );
    }

    /// A database written before `retired_at` existed must migrate in place and
    /// keep serving its rows (legacy rows read as live).
    #[tokio::test]
    async fn migrates_pre_existing_db_without_retired_at_column() {
        let conn = Connection::open_in_memory().unwrap();
        // The pre-soft-delete schema, verbatim.
        conn.execute_batch(
            "CREATE TABLE session_events (
                 session_id   TEXT    NOT NULL,
                 seq          INTEGER NOT NULL,
                 turn_id      TEXT,
                 event_type   TEXT    NOT NULL,
                 payload_json TEXT    NOT NULL,
                 created_at   INTEGER NOT NULL,
                 PRIMARY KEY (session_id, seq)
             );",
        )
        .unwrap();

        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        let legacy = user_message(tid, "written before the migration", at);
        conn.execute(
            "INSERT INTO session_events
             (session_id, seq, turn_id, event_type, payload_json, created_at)
             VALUES (?1, 1, ?2, 'user_message', ?3, ?4)",
            params![
                session_id_to_string(&sid).unwrap(),
                tid.to_string(),
                serde_json::to_string(&legacy).unwrap(),
                at,
            ],
        )
        .unwrap();

        migrate_add_session_events(&conn).unwrap();
        // Idempotent on an already-migrated DB.
        migrate_add_session_events(&conn).unwrap();

        let store = SqliteEventStore::new(conn);
        let live = store.load_all_events(&sid).await.unwrap();
        assert_eq!(live.len(), 1, "legacy rows must read back as live");
        assert_eq!(live[0].seq, 1);

        assert_eq!(store.retire_from(&sid, 1).await.unwrap(), 1);
        assert!(store.load_all_events(&sid).await.unwrap().is_empty());
    }

    #[test]
    fn migrates_populated_replay_cursors_without_reusing_spent_attempts() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("events.sqlite");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE session_replay_cursors (
                 session_id TEXT NOT NULL, call_id TEXT NOT NULL,
                 attempts INTEGER NOT NULL, state TEXT NOT NULL, claim_token TEXT NOT NULL,
                 lease_until INTEGER NOT NULL, claim_generation INTEGER NOT NULL,
                 PRIMARY KEY (session_id, call_id)
             );
             INSERT INTO session_replay_cursors VALUES
                 ('s1', 'reused', 2, 'released', 'spent-token', 12345, 4),
                 ('s1', 'other', 1, 'active', 'live-token', 98765, 4);",
        )
        .unwrap();
        migrate_add_session_events(&conn).unwrap();
        drop(conn);

        let conn = Connection::open(&path).unwrap();
        migrate_add_session_events(&conn).unwrap();
        let rows = conn
            .prepare("SELECT request_seq, call_id, attempts, state, claim_token, lease_until, claim_generation
                      FROM session_replay_cursors ORDER BY call_id")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, i64>(5)?, row.get::<_, i64>(6)?))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                (
                    0,
                    "other".into(),
                    1,
                    "active".into(),
                    "live-token".into(),
                    98765,
                    4
                ),
                (
                    0,
                    "reused".into(),
                    2,
                    "released".into(),
                    "spent-token".into(),
                    12345,
                    4
                ),
            ]
        );
    }

    /// A `session_replay_cursors` table written before `state`/`lease_until`
    /// existed must migrate in place: legacy rows read as an already-expired
    /// active claim, so a new claim takes them over (attempt+1) rather than
    /// wedging the call forever.
    #[test]
    fn migrates_pre_existing_replay_cursor_table() {
        let conn = Connection::open_in_memory().unwrap();
        // The pre-lease cursor schema, verbatim.
        conn.execute_batch(
            "CREATE TABLE session_replay_cursors (
                 session_id   TEXT NOT NULL,
                 call_id      TEXT NOT NULL,
                 attempts     INTEGER NOT NULL,
                 claim_token  TEXT NOT NULL,
                 PRIMARY KEY (session_id, call_id)
             );
             INSERT INTO session_replay_cursors
                 (session_id, call_id, attempts, claim_token)
                 VALUES ('s1', 'call-1', 1, 'stale-token');",
        )
        .unwrap();

        migrate_add_session_events(&conn).unwrap();
        // Idempotent on an already-migrated DB.
        migrate_add_session_events(&conn).unwrap();

        // The new columns exist with the recoverable defaults.
        let state: String = conn
            .query_row(
                "SELECT state FROM session_replay_cursors WHERE call_id = 'call-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state, "active");
        let lease: i64 = conn
            .query_row(
                "SELECT lease_until FROM session_replay_cursors WHERE call_id = 'call-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(lease, 0, "legacy lease reads as already expired");
        let claim_gen: i64 = conn
            .query_row(
                "SELECT claim_generation FROM session_replay_cursors WHERE call_id = 'call-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(claim_gen, 0, "legacy claim_generation defaults to 0");
    }

    #[tokio::test]
    async fn punctuation_only_query_is_empty_not_error() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        store
            .append(&sid, 1, &user_message(tid, "hello world", at), at)
            .await
            .unwrap();
        let hits = store.search_events(&sid, "()[]{}!!!", 5).await.unwrap();
        assert!(hits.is_empty());
    }

    // -----------------------------------------------------------------------
    // append_batch — one transaction per batch, retire inside it, Barrier
    // durability restored either way
    // -----------------------------------------------------------------------

    #[test]
    fn tool_execution_reconciliation_requires_the_exact_live_sqlite_candidate() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        let session = session_id_to_string(&sample_session_id()).unwrap();
        let key = ToolExecutionKey {
            turn_id: TurnId::new_v4(),
            call_id: "ack".into(),
        };
        let event = SessionEvent::ToolExecutionSettled {
            key,
            attempt_id: uuid::Uuid::new_v4(),
            settlement: crate::session::ToolExecutionSettlement::Succeeded,
            at: 7,
        };
        let mut candidate = encode_event_row(3, &event, 9).unwrap();
        let lost = || SessionError::AppendOutcomeUnknown("lost commit acknowledgement".into());
        let verify = |conn: &Connection, row: &EncodedRow| {
            reconcile_tool_execution(conn, &session, row, 3, lost())
        };
        assert!(matches!(
            verify(&conn, &candidate),
            Err(SessionError::AppendOutcomeUnknown(_))
        ));

        // Persist the same semantic fact from a different command.
        let mut envelope: serde_json::Value = serde_json::from_str(&candidate.payload).unwrap();
        envelope["tool_execution_write_id"] = serde_json::json!(uuid::Uuid::new_v4());
        candidate.payload = envelope.to_string();
        with_synchronous_full(&mut conn, |conn| {
            let tx = begin_event_write(conn).unwrap();
            insert_event_rows(&tx, &session, std::slice::from_ref(&candidate)).unwrap();
            commit_event_write(tx).unwrap();
        })
        .unwrap();
        let mut competing = encode_event_row(3, &event, 9).unwrap();
        envelope["tool_execution_write_id"] = serde_json::json!(uuid::Uuid::new_v4());
        competing.payload = envelope.to_string();
        assert!(matches!(
            verify(&conn, &competing),
            Err(SessionError::AppendOutcomeUnknown(_))
        ));
        assert_eq!(
            verify(&conn, &candidate).unwrap(),
            ToolExecutionAppend::Reconciled(3)
        );
        conn.execute(
            "UPDATE session_events SET retired_at = 1 WHERE session_id = ?1 AND seq = 3",
            params![session],
        )
        .unwrap();
        assert!(matches!(
            verify(&conn, &candidate),
            Err(SessionError::AppendOutcomeUnknown(_))
        ));
    }

    /// Atomicity without an injected failure: pre-seed seq 3, then batch
    /// [1, 2, 3]. Row 3 collides on the primary key, and rows 1 and 2 —
    /// already INSERTed inside the same transaction — must roll back with it.
    #[tokio::test]
    async fn a_batch_whose_third_row_collides_leaves_nothing_behind() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        store
            .append(&sid, 3, &turn_started(tid, at), at)
            .await
            .unwrap();
        let batch = vec![
            (turn_started(tid, at), at),
            (user_message(tid, "x", at), at),
            (turn_started(tid, at), at),
        ];
        let err = store
            .append_batch(&sid, 1, &batch, None, Durability::Normal)
            .await
            .unwrap_err();
        assert!(matches!(err, SessionError::Storage(_)), "{err:?}");
        let live: Vec<_> = store
            .load_all_events(&sid)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.seq)
            .collect();
        assert_eq!(
            live,
            vec![3],
            "rows 1 and 2 must have rolled back with row 3"
        );
    }

    #[tokio::test]
    async fn retire_and_insert_are_one_transaction() {
        let store = make_store();
        let sid = sample_session_id();
        let tid = uuid::Uuid::new_v4();
        let at = now_ms();
        for seq in 1..=3 {
            store
                .append(&sid, seq, &user_message(tid, "old", at), at)
                .await
                .unwrap();
        }
        // Makes seq 5 collide below.
        store
            .append(&sid, 5, &turn_started(tid, at), at)
            .await
            .unwrap();
        let batch = vec![(run_finished("r", at), at), (turn_started(tid, at), at)];
        store
            .append_batch(&sid, 4, &batch, Some(Retire::From(2)), Durability::Normal)
            .await
            .unwrap_err();
        let live: Vec<_> = store
            .load_all_events(&sid)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.seq)
            .collect();
        assert_eq!(
            live,
            vec![1, 2, 3, 5],
            "a failed batch must not have retired anything either"
        );
        // And the successful shape: the batch's own rows are live, the retired
        // range is not.
        let batch = vec![(run_finished("r", at), at)];
        store
            .append_batch(&sid, 6, &batch, Some(Retire::From(2)), Durability::Normal)
            .await
            .unwrap();
        let live: Vec<_> = store
            .load_all_events(&sid)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.seq)
            .collect();
        assert_eq!(live, vec![1, 6]);
        // Seq 1 is live and still says "old", so it MUST still hit; seqs 2 and
        // 3 were retired and must be gone from the mirror as well.
        let mut hits: Vec<_> = store
            .search_events(&sid, "old", 10)
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.seq)
            .collect();
        hits.sort_unstable();
        assert_eq!(
            hits,
            vec![1],
            "From deletes the BM25 mirror for the retired range like retire_from"
        );
    }

    /// The connection's CURRENT `PRAGMA synchronous` (OFF = 0, NORMAL = 1,
    /// FULL = 2), read off the same connection the batch wrote through.
    fn pragma_synchronous(conn: &Connection) -> i64 {
        conn.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))
            .unwrap()
    }

    /// Put the connection at production's resting level (`open_sqlite_safe`
    /// sets NORMAL; a bare in-memory connection defaults to FULL, which would
    /// make "raised to FULL" indistinguishable from "never raised").
    fn rest_at_normal(conn: &Connection) {
        conn.execute_batch("PRAGMA synchronous=NORMAL").unwrap();
        assert_eq!(pragma_synchronous(conn), 1);
    }

    #[tokio::test]
    async fn receipt_policy_is_enforced_on_the_real_wal_connection() {
        let dir = tempfile::tempdir().unwrap();
        let conn =
            crate::utils::sqlite_open::open_sqlite_safe(&dir.path().join("receipt.db")).unwrap();
        migrate_add_session_events(&conn).unwrap();
        let store = SqliteEventStore::new(conn);
        let sid = sample_session_id();
        let at = now_ms();
        let finish = SessionEvent::RunFinished {
            run_id: "run".into(),
            outcome: crate::session::events::RunOutcome::Completed,
            at,
        };
        store
            .append_batch(
                &sid,
                1,
                &[(run_started("run", at), at), (finish, at)],
                None,
                Durability::Normal,
            )
            .await
            .unwrap();
        let mut conn = store.conn.lock().await;
        assert_eq!(pragma_synchronous(&conn), 1);
        with_synchronous_full(&mut conn, |c| {
            let tx = begin_event_write(c).unwrap();
            let mode: String = tx
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .unwrap();
            let fullfsync: i64 = tx.query_row("PRAGMA fullfsync", [], |r| r.get(0)).unwrap();
            let level = pragma_synchronous(&tx);
            eprintln!(
                "platform={} journal_mode={mode} synchronous={level} fullfsync={fullfsync}",
                std::env::consts::OS
            );
            assert_eq!(mode, "wal");
            assert_eq!(level, 2);
            #[cfg(target_os = "macos")]
            assert_eq!(fullfsync, 1);
        })
        .unwrap();
        assert_eq!(pragma_synchronous(&conn), 1);
    }

    #[tokio::test]
    async fn barrier_restores_normal_after_success_and_after_failure() {
        async fn sync(s: &SqliteEventStore) -> i64 {
            let conn = s.conn.lock().await;
            pragma_synchronous(&conn)
        }
        let store = make_store();
        rest_at_normal(&*store.conn.lock().await);
        let sid = sample_session_id();
        let at = now_ms();
        store
            .append_batch(
                &sid,
                1,
                &[(run_started("r", at), at)],
                None,
                Durability::Barrier,
            )
            .await
            .unwrap();
        assert_eq!(
            sync(&store).await,
            1,
            "NORMAL restored after a Barrier commit"
        );
        store
            .append_batch(
                &sid,
                1,
                &[(run_started("r", at), at)],
                None,
                Durability::Barrier,
            )
            .await
            .unwrap_err();
        assert_eq!(
            sync(&store).await,
            1,
            "NORMAL restored after a Barrier rollback"
        );
    }

    /// The raise itself, observed from INSIDE the window: while the closure
    /// runs — and it runs a real `write_batch` — `PRAGMA synchronous` reads
    /// FULL, and after it returns the connection is back at NORMAL. Starting
    /// from NORMAL is what makes this a guard: on a fresh in-memory connection
    /// (default FULL) a deleted raise would still read 2.
    #[tokio::test]
    async fn barrier_raises_full_for_the_transaction_and_only_for_it() {
        let store = make_store();
        let sid = sample_session_id();
        let session_key = session_id_to_string(&sid).unwrap();
        let at = now_ms();
        let rows = vec![EncodedRow {
            seq: 1,
            turn_id: None,
            event_type: event_type_tag(&run_started("r", at)),
            payload: encode_row(&run_started("r", at)).unwrap(),
            created_at: at,
            fts_body: None,
        }];
        let mut conn = store.conn.lock().await;
        rest_at_normal(&conn);
        let (inside, written) = with_synchronous_full(&mut conn, |c| {
            let inside = pragma_synchronous(c);
            (
                inside,
                write_batch(c, &sid, &session_key, &rows, None, at, &[]),
            )
        })
        .unwrap();
        written.unwrap();
        assert_eq!(inside, 2, "the transaction ran under FULL");
        assert_eq!(pragma_synchronous(&conn), 1, "back to NORMAL after it");
        let live: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM session_events WHERE session_id = ?1",
                params![session_key],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(live, 1, "the row written inside the window is committed");
    }

    /// A `Normal` batch does not touch the pragma at all — whatever level the
    /// connection was opened at survives it — while a `Barrier` batch lands
    /// on NORMAL (the store's resting level), not on "whatever it was before".
    #[tokio::test]
    async fn a_normal_batch_leaves_the_pragma_alone() {
        async fn sync(s: &SqliteEventStore) -> i64 {
            let conn = s.conn.lock().await;
            pragma_synchronous(&conn)
        }
        let store = make_store();
        let sid = sample_session_id();
        let at = now_ms();
        store
            .conn
            .lock()
            .await
            .execute_batch("PRAGMA synchronous=OFF")
            .unwrap();
        store
            .append_batch(
                &sid,
                1,
                &[(SessionEvent::SessionWoken { prior_head: 0, at }, at)],
                None,
                Durability::Normal,
            )
            .await
            .unwrap();
        assert_eq!(
            sync(&store).await,
            0,
            "a Normal batch must not raise or restore anything"
        );
        store
            .append_batch(
                &sid,
                2,
                &[(run_started("r", at), at)],
                None,
                Durability::Barrier,
            )
            .await
            .unwrap();
        assert_eq!(
            sync(&store).await,
            1,
            "a Barrier batch restores NORMAL, not the previous OFF"
        );
    }

    #[tokio::test]
    async fn an_empty_batch_with_nothing_to_retire_is_refused() {
        let store = make_store();
        let err = store
            .append_batch(&sample_session_id(), 1, &[], None, Durability::Normal)
            .await
            .unwrap_err();
        assert!(matches!(err, SessionError::Other(_)));
    }

    // -----------------------------------------------------------------------
    // Per-row decode: the envelope, the three row verdicts, and the isolation
    // of one bad row to the session that holds it
    // -----------------------------------------------------------------------

    /// A row exactly as another build would have written it — see
    /// [`SqliteEventStore::insert_raw_row_for_test`].
    async fn raw_insert(
        store: &SqliteEventStore,
        sid: &SessionId,
        seq: i64,
        event_type: &str,
        json: &str,
    ) {
        store
            .insert_raw_row_for_test(sid, seq, event_type, json)
            .await;
    }

    #[test]
    fn every_row_carries_the_schema_version_and_omits_ignorable_when_false() {
        let json = encode_row(&user_message(uuid::Uuid::new_v4(), "hi", 1)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["v"], SESSION_EVENT_SCHEMA_VERSION);
        assert!(
            v.get("ignorable").is_none(),
            "absent, never `false`: {json}"
        );
        assert!(matches!(decode_row(1, 1, &json), DecodedRow::Event(_)));
    }

    #[test]
    fn tool_call_requested_identity_survives_encode_decode_row() {
        use crate::tools::descriptor::{ReplayPolicy, ToolCallIdentity};

        let event = SessionEvent::ToolCallRequested {
            turn_id: uuid::Uuid::new_v4(),
            call_id: "c".into(),
            name: "bash".into(),
            input: serde_json::json!({ "cmd": "ls" }),
            identity: Some(ToolCallIdentity {
                schema_version: 1,
                revision: 3,
                replay_policy: ReplayPolicy::Safe,
                replay_contract_fingerprint: None,
            }),
            at: 1,
        };
        let json = encode_row(&event).unwrap();
        let DecodedRow::Event(record) = decode_row(1, 1, &json) else {
            panic!("identity-bearing row must decode: {json}");
        };
        let SessionEvent::ToolCallRequested { identity, .. } = record.event else {
            panic!("expected ToolCallRequested");
        };
        assert_eq!(
            identity,
            Some(ToolCallIdentity {
                schema_version: 1,
                revision: 3,
                replay_policy: ReplayPolicy::Safe,
                replay_contract_fingerprint: None,
            })
        );

        let legacy = r#"{"type":"tool_call_requested","turn_id":"00000000-0000-0000-0000-000000000000","call_id":"c","name":"bash","input":{},"at":1,"v":1}"#;
        let DecodedRow::Event(record) = decode_row(2, 1, legacy) else {
            panic!("legacy row must decode");
        };
        let SessionEvent::ToolCallRequested { identity, .. } = record.event else {
            panic!("expected ToolCallRequested");
        };
        assert_eq!(identity, None);
    }

    #[test]
    fn an_unknown_variant_is_undecodable_unless_the_row_says_ignorable() {
        assert!(matches!(
            decode_row(7, 1, r#"{"type":"from_the_future","v":9}"#),
            DecodedRow::Undecodable(UndecodableRecord { seq: 7, kind_tag: Some(t), .. }) if t == "from_the_future"
        ));
        assert!(matches!(
            decode_row(8, 1, r#"{"type":"from_the_future","ignorable":true}"#),
            DecodedRow::Skipped { seq: 8, kind_tag } if kind_tag == "from_the_future"
        ));
        // A missing key reads as false; a KNOWN variant that will not parse is
        // corruption, not skippable.
        assert!(matches!(
            decode_row(9, 1, r#"{"type":"from_the_future","ignorable":"yes"}"#),
            DecodedRow::Undecodable(_)
        ));
        assert!(matches!(
            decode_row(10, 1, r#"{"type":"tool_call_requested","ignorable":true}"#),
            DecodedRow::Undecodable(_)
        ));
        assert!(matches!(
            decode_row(11, 1, "{not json"),
            DecodedRow::Undecodable(UndecodableRecord { kind_tag: None, .. })
        ));
        // A KNOWN type whose body holds an unknown word of an INNER enum:
        // serde says `unknown variant` for that too, but the row's own tag is
        // not the unknown one — corruption, never skippable.
        assert!(matches!(
            decode_row(
                12,
                1,
                r#"{"type":"run_finished","run_id":"r","outcome":"from_the_future","at":1,"ignorable":true}"#
            ),
            DecodedRow::Undecodable(UndecodableRecord { seq: 12, kind_tag: Some(t), .. }) if t == "run_finished"
        ));
    }

    /// `decode_row` tells "a `type` this build does not know" from "a `type` it
    /// knows whose body will not parse" by serde's rendered wording. That
    /// wording is serde's, not ours, so the shape the guard keys on —
    /// `unknown variant `<the row's own tag>`` — is pinned against REAL
    /// errors: a serde release that rewords it turns this red, instead of
    /// silently turning every row a newer build marked ignorable into
    /// corruption. The inner-enum case is the one the prefix alone cannot
    /// tell apart: it carries the same prefix with a different name after it.
    #[test]
    fn the_unknown_variant_guard_keys_on_serdes_own_wording() {
        let unknown =
            serde_json::from_str::<SessionEvent>(r#"{"type":"from_the_future"}"#).unwrap_err();
        assert!(
            names_unknown_outer_variant(&unknown.to_string(), "from_the_future"),
            "serde no longer says `{UNKNOWN_VARIANT_PREFIX} `<tag>``: {unknown}"
        );
        let known =
            serde_json::from_str::<SessionEvent>(r#"{"type":"tool_call_requested"}"#).unwrap_err();
        assert!(
            !known.to_string().starts_with(UNKNOWN_VARIANT_PREFIX),
            "a known variant with a broken body must not read as unknown: {known}"
        );
        let inner = serde_json::from_str::<SessionEvent>(
            r#"{"type":"run_finished","run_id":"r","outcome":"from_the_future","at":1}"#,
        )
        .unwrap_err();
        assert!(
            inner.to_string().starts_with(UNKNOWN_VARIANT_PREFIX),
            "the premise: an inner unknown word renders the same prefix: {inner}"
        );
        assert!(
            !names_unknown_outer_variant(&inner.to_string(), "run_finished"),
            "the guard must not read the inner word as the row's own tag: {inner}"
        );
    }

    #[tokio::test]
    async fn one_bad_row_refuses_only_its_own_session() {
        let store = make_store();
        let (a, b) = (SessionKey::main("a"), SessionKey::main("b"));
        for sid in [&a, &b] {
            store.append(sid, 1, &run_started("r", 1), 1).await.unwrap();
        }
        raw_insert(
            &store,
            &a,
            2,
            "from_the_future",
            r#"{"type":"from_the_future"}"#,
        )
        .await;
        let err = store.load_all_events(&a).await.unwrap_err();
        assert!(
            matches!(
                err,
                SessionError::UndecodableRecord(UndecodableRecord { seq: 2, .. })
            ),
            "{err}"
        );
        assert_eq!(store.load_all_events(&b).await.unwrap().len(), 1);
        // The marker scan: a bad MARKER row refuses only that session's slice.
        raw_insert(
            &store,
            &a,
            3,
            "run_finished",
            r#"{"type":"run_finished","outcome":"???"}"#,
        )
        .await;
        let groups = store.load_run_markers().await.unwrap();
        assert!(matches!(
            &groups.iter().find(|(s, _)| *s == a).unwrap().1,
            Err(u) if u.seq == 3
        ));
        assert!(matches!(
            &groups.iter().find(|(s, _)| *s == b).unwrap().1,
            Ok(m) if m.len() == 1
        ));
        // `retire_record` is the single-record exit doctor --fix takes.
        assert!(store.retire_record(&a, 2).await.unwrap());
        assert!(!store.retire_record(&a, 2).await.unwrap(), "idempotent");
    }

    #[tokio::test]
    async fn an_ignorable_row_is_skipped_by_readers_and_counted_by_load_rows() {
        let store = make_store();
        let sid = sample_session_id();
        store
            .append(&sid, 1, &run_started("r", 1), 1)
            .await
            .unwrap();
        raw_insert(
            &store,
            &sid,
            2,
            "from_the_future",
            r#"{"type":"from_the_future","ignorable":true}"#,
        )
        .await;
        assert_eq!(store.load_all_events(&sid).await.unwrap().len(), 1);
        let rows = store.load_rows(&sid).await.unwrap();
        assert_eq!(
            rows.iter()
                .filter(|r| matches!(r, DecodedRow::Skipped { .. }))
                .count(),
            1
        );
    }

    /// The schema evolves by adding columns and never by gating on a version
    /// number: a gate that refuses to open an older or newer file is fail-dead
    /// for every session at once, while an added column reads as NULL on the
    /// rows written before it (spec 7.4).
    #[test]
    fn the_event_table_migration_only_ever_adds_columns() {
        let src = crate::utils::source_scan::production_code_lines(include_str!("store.rs"));
        let alters: Vec<&str> = src
            .lines()
            .filter(|l| l.contains("ALTER TABLE session_events"))
            .collect();
        assert!(
            !alters.is_empty() && alters.iter().all(|l| l.contains("ADD COLUMN")),
            "{alters:?}"
        );
        assert!(
            !src.contains("user_version"),
            "a schema gate is fail-dead (spec 7.4)"
        );
    }

    /// [`SESSION_EVENT_STORE_READERS`]'s first column equals the set of files
    /// whose production code reads the handle — equality, both directions,
    /// derived from the tree by the walk the table's doc names. This file is
    /// in the set on its own merits (`retire_live_events`), not by exclusion.
    /// Mutation (T17): comment out one row ⇒ red naming that file.
    #[test]
    fn the_event_store_reader_census_matches_the_tree() {
        use crate::utils::source_scan::files_whose_production_code_reads;
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let found = files_whose_production_code_reads(&root, "global_session_event_store");
        let listed: std::collections::BTreeSet<String> = SESSION_EVENT_STORE_READERS
            .iter()
            .map(|(file, _)| (*file).to_string())
            .collect();
        assert_eq!(
            SESSION_EVENT_STORE_READERS.len(),
            listed.len(),
            "a file is listed twice in SESSION_EVENT_STORE_READERS"
        );
        assert!(
            !found.is_empty(),
            "self-protection: the walk found no reader at all — blind, not clean"
        );
        assert_eq!(
            found, listed,
            "a reader of the session-event-store handle appeared or vanished; update \
             SESSION_EVENT_STORE_READERS with what a missing handle reads as there"
        );
    }
}
