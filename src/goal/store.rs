//! `GoalStore` — `SQLite` persistence for standing goals, keyed by session.
//!
//! One row per session (PK = `session_id`), goal serialized as a JSON blob.
//! Opens via the process-safe helper (`open_sqlite_safe`, Spec C) so it
//! never races the daemon's other `SQLite` writers. Survives `/resume`.
//!
//! Two writers exist, and only one of them may be used outside this module:
//!
//! - [`GoalStore::put_with_origin`] — the production writer. Writes the goal
//!   row and the session's telecom origin in one transaction.
//! - [`GoalStore::put_without_origin`] — writes the goal row alone. It is
//!   crate-private and quarantined by a census, because a goal written
//!   without its origin either inherits a stale origin (and can then never
//!   fire) or silently downgrades a public goal to an ordinary one.
//!
//! One reader of the origin exists, and it is the same story: the origin must
//! be read inside the claim's critical section, so the public wrapper
//! ([`GoalStore::origin_for`]) is crate-private and quarantined too.
//!
//! [`GoalStore::try_claim_continuation`] (the UNBOUND claim) is likewise
//! deliberately unreachable from production code: it re-opens the
//! snapshot-then-claim gap that [`GoalStore::try_claim_continuation_bound`]
//! closes, and a census in the execution-engine tests reds the moment a
//! caller appears. It is kept public only so the census can find it.

use std::path::Path;

use crate::error::{AlephError, Result};
use crate::goal::pursuit;
use crate::goal::types::{Goal, GoalStatus};

/// Wall-clock milliseconds since the Unix epoch, or `0` if the system clock
/// is somehow before the epoch. The `map_or(0, ...)` keeps the public API
/// fail-soft (no panic on a misconfigured host clock) at the cost of any
/// pre-1970 timestamp — not a real concern in production.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// A claimed continuation presumed dead once this long past its due wake — the
/// pursuit then re-claims instead of staying blocked forever on a marker whose
/// task was killed (daemon crash, panicked task). Same grace the loop's tick
/// pipeline uses.
const PENDING_STALE_GRACE_MS: u64 = 60_000;

/// Delay before a continuation that lost the session run-slot (`AgentBusy`) is
/// retried. Well under `PENDING_STALE_GRACE_MS` so a re-armed continuation is
/// never treated as stale before it wakes. Mirrors the loop's busy retry.
const BUSY_RETRY_DELAY_MS: u64 = 30_000;

// Same invariant as the loop's: a re-armed continuation (busy or
// authority-unknown) must never read as stale before it wakes.
const _: () = assert!(BUSY_RETRY_DELAY_MS < PENDING_STALE_GRACE_MS);

/// How long an in-flight objective-gate arbitration suppresses a second one.
/// The gate is a shell command the caller runs with the session run-slot free,
/// so a user turn completing inside its window re-enters the hook; the pending
/// marker dedups it. Unlike a Fire continuation (an LLM turn, bounded by
/// `PENDING_STALE_GRACE_MS`), a gate can be a `cargo test`/`just verify`-class
/// command lasting minutes, so it gets its own longer grace before a presumed-
/// dead gate task is re-arbitrated — 15 minutes, since a full-repo verify on a
/// large workspace legitimately outlasts the old 5-minute value and a
/// re-entering hook would otherwise spawn a SECOND concurrent gate (the CAS
/// write-back makes that wasteful, not corrupting, but the dedup promise is
/// the point of the marker). A marker stranded by a mid-gate status
/// change still self-heals at the shorter Fire-path grace once the goal leaves
/// `Complete`.
const GATE_STALE_GRACE_MS: u64 = 900_000;

/// Outcome of [`GoalStore::try_claim_continuation`] — the single atomic decision
/// the post-run continuation hook acts on. Mirrors `looping::TickDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContinuationDecision {
    /// The model self-reported `complete` on an autonomous goal and an objective
    /// gate is configured: the caller must run the gate and then commit the
    /// verdict via [`GoalStore::commit_gate_pass`] (passed, or vetoed with no
    /// runway left) or [`GoalStore::claim_after_gate_veto`] (vetoed, runway left).
    /// Nothing was written — gate arbitration owns the transition.
    AwaitingGate(Box<Goal>),
    /// A continuation was claimed: the iteration is spent, the pending marker is
    /// stamped. Spawn it with `delay_ms`; at fire time it must
    /// [`GoalStore::confirm_fire`] with `wake_ms` before executing.
    Fire {
        /// The saved step, including the iteration spent under the claim lock.
        claimed: Box<Goal>,
        delay_ms: u64,
        wake_ms: u64,
        prompt: String,
    },
    /// A structural cap tripped: the goal was persisted as `Blocked` with `note`
    /// (returned so the caller can log / notify the origin channel).
    Exhausted { note: String },
    /// Nothing to do: no goal, passive goal, terminal goal, or a continuation is
    /// already in flight.
    Idle,
}

/// Outcome of [`GoalStore::try_claim_continuation_bound`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundClaim {
    /// The live goal is the one the caller pre-read; `decision` is the normal
    /// claim outcome and `origin` is the telecom context of THAT goal's creator
    /// (`None` = ordinary), read in the same critical section as the claim.
    Claimed {
        decision: ContinuationDecision,
        origin: Option<crate::gateway::telecom::TelecomPublicContext>,
    },
    /// The goal was cleared or replaced since the caller's pre-read. Nothing
    /// was written; the caller must drop its snapshot-derived work.
    Replaced,
    /// The live goal's telecom origin is unreadable or belongs to another
    /// goal (reason attached). Nothing was written; the run must not execute.
    Refused(String),
}

/// Outcome of [`GoalStore::bound_origin`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundOrigin {
    /// The live goal is the pre-read one; its creator origin (`None` = ordinary).
    Origin(Option<crate::gateway::telecom::TelecomPublicContext>),
    /// The goal was cleared or replaced since the caller's pre-read.
    Replaced,
    /// The origin is unreadable or belongs to another goal (reason attached).
    Refused(String),
}

/// Outcome of [`GoalStore::rearm_after_busy`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RearmDecision {
    /// Re-spawn the same continuation after `delay_ms`, confirming `wake_ms`.
    Retry { delay_ms: u64, wake_ms: u64 },
    /// A cap tripped while the collision played out: the goal was blocked with
    /// `note` (returned so the caller notifies the origin channel — R5).
    Exhausted { note: String },
    /// Goal gone, terminal, or already re-claimed — drop this continuation.
    Drop,
}

/// Fire-time verdict for a claimed continuation.
///
/// `confirm_fire` used to return a bare `bool`, whose `false` meant "this
/// continuation was superseded — skip silently". That is the right handling
/// for a supersession and exactly the WRONG handling for a wake that is now
/// out of bounds: skipping silently would trade "runs past the user's limit"
/// for "stalls forever with the goal still Active and nothing left to claim
/// it". The out-of-bounds case therefore carries the note its caller must
/// push to the origin channel, exactly as the `Exhausted` claim decision does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FireDecision {
    /// Still the continuation on the books, still in bounds — execute it.
    Proceed,
    /// Superseded (goal cleared / completed / re-claimed) — skip silently.
    Superseded,
    /// The wall-clock bound elapsed while this continuation waited. The goal
    /// has been Blocked with `note` in the same guard; the caller notifies.
    OutOfBounds { note: String },
}

/// Outcome of [`GoalStore::commit_field_update`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldUpdate {
    /// The update committed as computed (live status still matched the
    /// snapshot the caller derived the update from).
    Committed,
    /// The goal vanished between the caller's read and the write — nothing
    /// was persisted.
    Gone,
    /// The non-lifecycle fields committed, but a concurrent lifecycle
    /// transition won the read→write gap; the caller's status write (and its
    /// lifecycle companions) was superseded by the live status carried here.
    StatusSuperseded(GoalStatus),
}

pub struct GoalStore {
    // Routed through `crate::sync_primitives` so a loom concurrency test can
    // exercise the same claim CAS the looping module already exercises under
    // loom. Using `std::sync::Mutex` directly bypasses the crate convention
    // (R8 / sync primitives import rule) and prevents the swap.
    conn: crate::sync_primitives::Mutex<rusqlite::Connection>,
}

impl GoalStore {
    /// Open (creating if needed) the goal DB at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| AlephError::other(e.to_string()))?;
        }
        let conn = crate::utils::sqlite_open::open_sqlite_safe(path)
            .map_err(|e| AlephError::other(format!("goal store open: {e}")))?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS goals (
                 session_id TEXT PRIMARY KEY,
                 json       TEXT NOT NULL
             )",
            [],
        )
        .map_err(|e| AlephError::other(format!("goal store init: {e}")))?;
        // One-shot "goal settled" watcher-notification markers (see
        // `try_claim_settle_notify`). One row per session; a replaced or
        // re-completed goal overwrites its session's row, so the table stays
        // bounded by the number of sessions with goals.
        conn.execute(
            "CREATE TABLE IF NOT EXISTS settle_notified (
                 session_id TEXT PRIMARY KEY,
                 stamp      TEXT NOT NULL
             )",
            [],
        )
        .map_err(|e| AlephError::other(format!("goal store init: {e}")))?;
        // Creator provenance (telecom origin), one row per session, validated
        // against the goal id on read. Deliberately NOT part of the `goals.json`
        // row: `Goal` is model-visible JSON / JSON Schema and must never carry
        // region or binding. Written only by `put_with_origin`, removed by
        // `delete`, in the same transaction as the goal row.
        conn.execute(
            "CREATE TABLE IF NOT EXISTS goal_telecom_origin (
                 session_id TEXT PRIMARY KEY,
                 goal_id    TEXT NOT NULL,
                 marker     TEXT NOT NULL
             )",
            [],
        )
        .map_err(|e| AlephError::other(format!("goal store init: {e}")))?;
        Ok(Self {
            conn: crate::sync_primitives::Mutex::new(conn),
        })
    }

    fn lock(&self) -> crate::sync_primitives::MutexGuard<'_, rusqlite::Connection> {
        // P7 lock-safety: never propagate poison.
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Upsert the goal for its session (replaces any existing one) WITHOUT
    /// touching the session's telecom-origin row.
    ///
    /// This is NOT the writer production uses. A goal row written here
    /// inherits whatever origin row the session already had:
    ///
    /// - a session that already had an origin row keeps the STALE marker,
    ///   which `origin_locked` refuses ("origin belongs to a different
    ///   goal"), so the goal can never fire;
    /// - a session that never had one reads as `LegacyUnproven`, which
    ///   restores as `None` — a public goal silently downgraded to ordinary.
    ///
    /// Production writers must use [`Self::put_with_origin`], which writes
    /// the goal and its origin in one transaction. A census in the
    /// execution-engine tests pins that: no production code outside this
    /// module may call this writer.
    pub(crate) fn put_without_origin(&self, goal: &Goal) -> Result<()> {
        Self::put_locked(&self.lock(), goal)
    }

    /// Fetch the goal for `session_id`, if any. A missing row is `Ok(None)`;
    /// corrupt JSON is also `Ok(None)` (fail-safe: a bad row must never wedge
    /// prompt assembly). Real DB errors propagate via `?` rather than being
    /// silently swallowed as "not found".
    pub fn get(&self, session_id: &str) -> Result<Option<Goal>> {
        Self::get_locked(&self.lock(), session_id)
    }

    /// Create (or replace) the session's goal together with its creator's
    /// telecom origin, atomically under one lock and one transaction.
    ///
    /// `origin` is the creating run's public context (`None` = an ordinary run
    /// and is recorded as such, so a new objective under an ordinary run
    /// REPLACES a previous public origin instead of inheriting it). It must come
    /// from the server-seeded run origin, never from tool arguments.
    pub fn put_with_origin(
        &self,
        goal: &Goal,
        origin: Option<&crate::gateway::telecom::TelecomPublicContext>,
    ) -> Result<()> {
        let marker = serde_json::to_string(
            &crate::gateway::telecom::PersistedTelecomMarker::capture(origin),
        )
        .map_err(|e| AlephError::other(format!("goal origin serialize: {e}")))?;
        let mut guard = self.lock();
        let tx = guard
            .transaction()
            .map_err(|e| AlephError::other(format!("goal put: {e}")))?;
        Self::put_locked(&tx, goal)?;
        tx.execute(
            "INSERT INTO goal_telecom_origin (session_id, goal_id, marker) VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id) DO UPDATE SET goal_id = excluded.goal_id, marker = excluded.marker",
            rusqlite::params![goal.session_id, goal.id, marker],
        )
        .map_err(|e| AlephError::other(format!("goal origin put: {e}")))?;
        tx.commit()
            .map_err(|e| AlephError::other(format!("goal put: {e}")))
    }

    /// What an autonomous run for `goal` must restore as its telecom origin.
    ///
    /// - no row (goal written before origins existed) -> `LegacyUnproven`
    ///   (restores as `None`; a stated limitation, see `persisted_marker`);
    /// - row for a different goal id (the goal row was swapped without its
    ///   origin) -> `Refuse`: the new goal must neither inherit the old origin
    ///   nor be assumed ordinary;
    /// - unreadable / unknown marker -> `Refuse`.
    ///
    /// Crate-private on purpose: the origin must be read INSIDE the claim's
    /// critical section, together with the goal row it is about to claim (see
    /// [`Self::origin_locked`]). A caller that read the goal, then awaited,
    /// then read the origin here would re-open the snapshot-then-claim gap
    /// the bound claim exists to close. A census in the execution-engine
    /// tests pins that: no production code outside this module may call it.
    pub(crate) fn origin_for(&self, goal: &Goal) -> Result<crate::gateway::telecom::MarkerRestore> {
        Self::origin_locked(&self.lock(), goal)
    }

    /// [`Self::origin_for`] under an already-held connection lock, so a claim
    /// can read the origin in the SAME critical section as the goal row it is
    /// about to claim (no await point between the two).
    fn origin_locked(
        conn: &rusqlite::Connection,
        goal: &Goal,
    ) -> Result<crate::gateway::telecom::MarkerRestore> {
        use crate::gateway::telecom::{MarkerRestore, PersistedTelecomMarker};
        use rusqlite::OptionalExtension;
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT goal_id, marker FROM goal_telecom_origin WHERE session_id = ?1",
                rusqlite::params![goal.session_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| AlephError::other(format!("goal origin get: {e}")))?;
        let Some((goal_id, marker)) = row else {
            return Ok(MarkerRestore::LegacyUnproven);
        };
        if goal_id != goal.id {
            return Ok(MarkerRestore::Refuse(
                "goal telecom origin belongs to a different goal; refusing to run it as ordinary"
                    .into(),
            ));
        }
        // `Deserialize` never errors: bad input becomes `Corrupt`/`Unknown`.
        let parsed = serde_json::from_str::<PersistedTelecomMarker>(&marker)
            .unwrap_or(PersistedTelecomMarker::Corrupt(serde_json::Value::Null));
        Ok(parsed.restore())
    }

    /// The context an autonomous run of the LIVE `goal` restores, resolved
    /// under the held lock. `Err(reason)` = untrustworthy origin, the run must
    /// not execute.
    fn live_origin_locked(
        conn: &rusqlite::Connection,
        goal: &Goal,
    ) -> Result<std::result::Result<Option<crate::gateway::telecom::TelecomPublicContext>, String>>
    {
        use crate::gateway::telecom::MarkerRestore;
        Ok(match Self::origin_locked(conn, goal)? {
            MarkerRestore::Public(ctx) => Ok(Some(ctx)),
            MarkerRestore::Ordinary | MarkerRestore::LegacyUnproven => Ok(None),
            MarkerRestore::Refuse(reason) => Err(reason),
        })
    }

    /// True when the live goal's creator origin is trustworthy AND equals
    /// `expected` (what the caller captured when it claimed the step). The
    /// compare half of every re-arm: a claimed step carries its origin by
    /// value across an await / sleep, and that capture is only valid while the
    /// goal it was captured for still owns the origin row.
    fn live_origin_is(
        conn: &rusqlite::Connection,
        live: &Goal,
        expected: Option<&crate::gateway::telecom::TelecomPublicContext>,
    ) -> Result<bool> {
        Ok(matches!(
            Self::live_origin_locked(conn, live)?,
            Ok(ref o) if o.as_ref() == expected
        ))
    }

    /// Test hook: make the stored origin marker unreadable.
    #[cfg(test)]
    pub(crate) fn corrupt_origin_marker_for_test(&self, session_id: &str) {
        self.lock()
            .execute(
                "UPDATE goal_telecom_origin SET marker = 'not json' WHERE session_id = ?1",
                rusqlite::params![session_id],
            )
            .unwrap();
    }

    /// Remove the standing goal for `session_id` and its origin (no-op if absent).
    pub fn delete(&self, session_id: &str) -> Result<()> {
        let mut guard = self.lock();
        let tx = guard
            .transaction()
            .map_err(|e| AlephError::other(format!("goal delete: {e}")))?;
        tx.execute(
            "DELETE FROM goals WHERE session_id = ?1",
            rusqlite::params![session_id],
        )
        .map_err(|e| AlephError::other(format!("goal delete: {e}")))?;
        tx.execute(
            "DELETE FROM goal_telecom_origin WHERE session_id = ?1",
            rusqlite::params![session_id],
        )
        .map_err(|e| AlephError::other(format!("goal delete: {e}")))?;
        tx.execute(
            "DELETE FROM settle_notified WHERE session_id = ?1",
            rusqlite::params![session_id],
        )
        .map_err(|e| AlephError::other(format!("goal delete: {e}")))?;
        tx.commit()
            .map_err(|e| AlephError::other(format!("goal delete: {e}")))
    }

    /// Read a goal under an already-held connection lock (the atomic-claim
    /// helpers below read → decide → write inside ONE guard).
    fn get_locked(conn: &rusqlite::Connection, session_id: &str) -> Result<Option<Goal>> {
        use rusqlite::OptionalExtension;
        let row: Option<Option<Goal>> = conn
            .query_row(
                "SELECT json FROM goals WHERE session_id = ?1",
                rusqlite::params![session_id],
                |r| {
                    let s = r.get_ref(0)?.as_str()?;
                    Ok(match serde_json::from_str::<Goal>(s) {
                        Ok(goal) => Some(goal),
                        Err(e) => {
                            tracing::error!(
                                session_id = %session_id,
                                error = %e,
                                "failed to deserialize stored goal JSON"
                            );
                            None
                        }
                    })
                },
            )
            .optional()
            .map_err(|e| AlephError::other(format!("goal get: {e}")))?;
        Ok(row.flatten())
    }

    /// Write a goal under an already-held connection lock (see [`Self::get_locked`]).
    fn put_locked(conn: &rusqlite::Connection, goal: &Goal) -> Result<()> {
        let json = serde_json::to_string(goal)
            .map_err(|e| AlephError::other(format!("goal serialize: {e}")))?;
        conn.execute(
            "INSERT INTO goals (session_id, json) VALUES (?1, ?2)
             ON CONFLICT(session_id) DO UPDATE SET json = excluded.json",
            rusqlite::params![goal.session_id, json],
        )
        .map_err(|e| AlephError::other(format!("goal put: {e}")))?;
        Ok(())
    }

    /// The continuation hook's whole post-run decision, under ONE lock guard:
    /// seed the token baseline, gate on an in-flight continuation, then either
    /// claim the next continuation (spend the iteration, stamp the pending
    /// marker) or block an exhausted goal with its reason. The read→await→write
    /// shape it replaces leaked iterations: a continuation that lost the session
    /// run-slot (`AgentBusy`) had already been counted, so every user message
    /// that raced a pursuit silently burned one autonomous step for zero work —
    /// and if that colliding run then failed (its own hook never runs), the goal
    /// stalled `Active` with nothing in flight.
    ///
    /// `tokens_total` is the session's live cumulative token count (`None` →
    /// unavailable, budget unenforced this round). `gate_configured` reflects the
    /// global `[[stop_hooks]]` gate OR a per-goal `gate_command`; when the model
    /// has self-reported `complete` under one, this returns
    /// [`ContinuationDecision::AwaitingGate`] and writes nothing — gate
    /// arbitration is the caller's (it is async, and must not run under the lock).
    ///
    /// `workspace` is the claiming run's project root, recorded on the goal so
    /// later hook-less wakes can rebuild the continuation in the same project.
    /// `None` means "no workspace information" (the wake service re-claiming a
    /// goal it only knows from the store) — the stored value is KEPT, so the
    /// wake pipeline never wipes what the post-run hook recorded.
    ///
    /// **Unbound**: this claims whatever goal is live for the session right
    /// now. Production callers that act on a PRE-READ goal snapshot (its
    /// policy, its telecom origin) must use [`Self::try_claim_continuation_bound`]
    /// instead - a census in the execution-engine tests pins that.
    pub fn try_claim_continuation(
        &self,
        session_id: &str,
        tokens_total: Option<u64>,
        now_ms: u64,
        gate_configured: bool,
        workspace: Option<&str>,
    ) -> Result<ContinuationDecision> {
        let conn = self.lock();
        Self::claim_locked(
            &conn,
            session_id,
            tokens_total,
            now_ms,
            gate_configured,
            workspace,
        )
    }

    /// Claim a continuation for the goal the caller PRE-READ (`expected`),
    /// atomically with the resolution of that goal's creator telecom origin.
    ///
    /// The post-run hook and the wake service read a goal snapshot, then await
    /// (the live token read) before claiming; the user can replace the goal in
    /// that window. Claiming "whatever is live" and running it with the
    /// snapshot's origin would pair a new public goal with an old ordinary
    /// origin (or the reverse). Here, under ONE lock:
    ///
    /// 1. the live row must still be the same goal (id + creator identity),
    ///    else [`BoundClaim::Replaced`] and nothing is written;
    /// 2. the origin is read for the LIVE goal; unreadable/foreign ->
    ///    [`BoundClaim::Refused`], nothing written (no iteration spent);
    /// 3. only then the claim runs, and the origin that was read in step 2 is
    ///    returned WITH the decision - the caller spawns the run from it and
    ///    from nothing else.
    pub fn try_claim_continuation_bound(
        &self,
        expected: &Goal,
        tokens_total: Option<u64>,
        now_ms: u64,
        gate_configured: bool,
        workspace: Option<&crate::sandbox::context::ExecWorkspace>,
    ) -> Result<BoundClaim> {
        self.try_claim_continuation_in_directory(
            expected,
            tokens_total,
            now_ms,
            gate_configured,
            workspace,
            None,
        )
    }

    /// A post-run claim carries both the actual workspace and the session's
    /// selected directory (including a reset). A wake carries neither.
    pub(crate) fn try_claim_continuation_in_directory(
        &self,
        expected: &Goal,
        tokens_total: Option<u64>,
        now_ms: u64,
        gate_configured: bool,
        workspace: Option<&crate::sandbox::context::ExecWorkspace>,
        directory: Option<&crate::projects::DirectoryBinding>,
    ) -> Result<BoundClaim> {
        use crate::session::events::WorkspaceEvidence;
        let conn = self.lock();
        let Some(live) = Self::get_locked(&conn, &expected.session_id)? else {
            return Ok(BoundClaim::Replaced);
        };
        if !Self::same_goal(&live, expected) {
            return Ok(BoundClaim::Replaced);
        }
        let origin = match Self::live_origin_locked(&conn, &live)? {
            Ok(origin) => origin,
            Err(reason) => return Ok(BoundClaim::Refused(reason)),
        };
        let workspace = match workspace {
            Some(binding) => {
                let Some(path) = binding.root().to_str() else {
                    return Ok(BoundClaim::Refused(
                        "workspace path cannot be recorded losslessly".into(),
                    ));
                };
                let evidence = binding
                    .workspace_evidence()
                    .with_session_directory(directory);
                if directory.is_some() && evidence == WorkspaceEvidence::Unverified {
                    return Ok(BoundClaim::Refused(
                        "invalid session directory evidence".into(),
                    ));
                }
                Some((Some(path), evidence))
            }
            None => match directory {
                Some(binding) if binding.selection.is_some() => {
                    return Ok(BoundClaim::Refused("missing selected workspace".into()))
                }
                Some(binding) => Some((
                    None,
                    WorkspaceEvidence::NoWorkspace.with_session_directory(Some(binding)),
                )),
                None => None,
            },
        };
        let decision = Self::claim_goal_locked(
            &conn,
            live,
            tokens_total,
            now_ms,
            gate_configured,
            workspace,
        )?;
        Ok(BoundClaim::Claimed { decision, origin })
    }

    /// The creator origin of the LIVE goal, provided it is still the goal the
    /// caller pre-read (`expected`). For paths that restore an ALREADY-claimed
    /// step (the boot re-arm of a parked wake) and so have no claim to bind
    /// the read to; the step's own marker-keyed [`Self::confirm_fire`] is the
    /// second net for a goal replaced after this read.
    pub fn bound_origin(&self, expected: &Goal) -> Result<BoundOrigin> {
        let conn = self.lock();
        let Some(live) = Self::get_locked(&conn, &expected.session_id)? else {
            return Ok(BoundOrigin::Replaced);
        };
        if !Self::same_goal(&live, expected) {
            return Ok(BoundOrigin::Replaced);
        }
        Ok(match Self::live_origin_locked(&conn, &live)? {
            Ok(origin) => BoundOrigin::Origin(origin),
            Err(reason) => BoundOrigin::Refused(reason),
        })
    }

    /// Same goal for claim-binding purposes: same id AND same creator identity.
    /// The id alone is not enough - it is deterministic per (session,
    /// objective), so a same-objective re-set by someone else keeps it.
    fn same_goal(live: &Goal, expected: &Goal) -> bool {
        live.id == expected.id
            && live.handoff == expected.handoff
            && (live.handoff.is_none() || live.created_at_ms == expected.created_at_ms)
            && live.owner_user_id == expected.owner_user_id
            && live.scope_id == expected.scope_id
            && live.author_user_id == expected.author_user_id
    }

    fn same_step(live: &Goal, expected: &Goal) -> bool {
        Self::same_goal(live, expected) && live.continuations_used == expected.continuations_used
    }

    fn same_desktop_creation(live: &Goal, expected: &Goal) -> bool {
        (live.handoff.is_none() && expected.handoff.is_none()) || Self::same_goal(live, expected)
    }

    fn claim_locked(
        conn: &rusqlite::Connection,
        session_id: &str,
        tokens_total: Option<u64>,
        now_ms: u64,
        gate_configured: bool,
        workspace: Option<&str>,
    ) -> Result<ContinuationDecision> {
        let Some(current) = Self::get_locked(conn, session_id)? else {
            return Ok(ContinuationDecision::Idle);
        };
        Self::claim_goal_locked(
            conn,
            current,
            tokens_total,
            now_ms,
            gate_configured,
            workspace.map(|path| {
                (
                    Some(path),
                    crate::session::events::WorkspaceEvidence::legacy(Some(path)),
                )
            }),
        )
    }

    fn claim_goal_locked(
        conn: &rusqlite::Connection,
        mut current: Goal,
        tokens_total: Option<u64>,
        now_ms: u64,
        gate_configured: bool,
        workspace: Option<(Option<&str>, crate::session::events::WorkspaceEvidence)>,
    ) -> Result<ContinuationDecision> {
        // A later turn cannot retarget an already parked wake. A hook-less
        // claim carries no new evidence, whereas an explicit reset clears the path.
        let pending = current
            .pending_continuation_ms
            .is_some_and(|wake| now_ms < wake.saturating_add(PENDING_STALE_GRACE_MS));
        let mut workspace_changed = false;
        if let Some((path, evidence)) = workspace.filter(|_| !pending) {
            if current.workspace.as_deref() != path
                || current.workspace_evidence.as_ref() != Some(&evidence)
            {
                current.workspace = path.map(str::to_owned);
                current.workspace_evidence = Some(evidence);
                workspace_changed = true;
            }
        }
        // The model claimed completion and a gate must arbitrate it. Gate
        // arbitration is an async shell command the caller runs with the session
        // run-slot FREE, so a user turn completing inside that window re-enters
        // this hook — and without a guard each re-entry would launch ANOTHER
        // concurrent gate command (the `still_awaiting_gate` CAS only dedups the
        // write-BACK, not the command execution). Reuse the pending marker as an
        // in-flight gate guard (no new mechanism): stamp it on the first claim,
        // and while it is fresh return `Idle` so no second gate runs; past
        // `GATE_STALE_GRACE_MS` the gate task is presumed dead and we re-arbitrate.
        // No baseline to seed — the goal is Complete, not Active.
        if pursuit::awaiting_gate(&current, gate_configured) {
            if let Some(started) = current.pending_continuation_ms {
                if now_ms < started.saturating_add(GATE_STALE_GRACE_MS) {
                    return Ok(ContinuationDecision::Idle);
                }
            }
            let claimed = current.with_pending_continuation(Some(now_ms));
            Self::put_locked(conn, &claimed)?;
            return Ok(ContinuationDecision::AwaitingGate(Box::new(claimed)));
        }

        // Clear elapsed waits unless a live timer owns this wake. Boot recovery
        // needs both timestamps until confirm_fire consumes the timer.
        let original_waiting_until_ms = current.waiting_until_ms;
        let current = if current.waiting_until_ms.is_some_and(|until| {
            now_ms != 0
                && until <= now_ms
                && !(pending && current.pending_continuation_ms == Some(until))
        }) {
            current.without_wait(now_ms)
        } else {
            current
        };

        // Lazy token-baseline capture on the first claim that sees a budget
        // (codex `tokenStartFresh`): just captured → 0 spent, never a false
        // over-budget. Only meaningful for an Active pursuit — the budget is
        // consumed by the continuation path alone.
        let mut baseline_changed = false;
        let mut goal = current;
        if let (Some(_), false, true, Some(total)) = (
            goal.token_budget,
            goal.baseline_captured,
            goal.is_active(),
            tokens_total,
        ) {
            goal = goal.with_baseline(total, now_ms);
            baseline_changed = true;
        }
        // `dirty` covers every field the lazy self-clear / baseline seed /
        // workspace stamp above may have changed.
        let dirty = baseline_changed
            || workspace_changed
            || goal.waiting_until_ms != original_waiting_until_ms;
        // Budget enforcement needs the live total; without one (or without a
        // budget at all) pass 0 so only the iteration/deadline caps apply.
        let tokens_now = if goal.token_budget.is_some() {
            tokens_total.unwrap_or(0)
        } else {
            0
        };

        // A continuation already in flight blocks another claim — the fan-out
        // gate. Past the stale grace its task is presumed dead and the claim
        // proceeds (that task's own `confirm_fire` will then mismatch and skip).
        // A claimed wait-barrier TIMER also parks here: its wake is in the
        // future, so `now < wake + grace` holds for the whole park and no
        // second claim can race it.
        if pending {
            if dirty {
                Self::put_locked(conn, &goal)?;
            }
            return Ok(ContinuationDecision::Idle);
        }

        // Wait barrier: a parked pursuit claims its WAKE instead of its next
        // step (R7 — the model chose to park; this is pure clock/event
        // mechanics). A deadline barrier arms an exact timer through the very
        // same Fire machinery a normal continuation uses (confirm_fire CAS,
        // busy re-arm, stale-grace self-heal all apply unchanged); the wake
        // run spends one iteration like every autonomous run, so parking can
        // never smuggle extra runway past the R5 cap. A task barrier stays
        // Idle — the `GoalWakeService` clears it on the task's settle event
        // (boot recheck covers restarts). Wakes with no runway left stay Idle
        // too: exhaustion is arbitrated when the barrier clears, so a parked
        // goal is never Blocked while legitimately waiting.
        if let Some(park) = pursuit::wait_parked(&goal, now_ms) {
            if let pursuit::WaitPark::Timer { wake_ms } = park {
                // The bound must hold at the instant the wake EXECUTES, not
                // merely when it is claimed: this claim arms a timer that
                // fires up to hours from now, and `confirm_fire` matches the
                // marker, not the clock. A wake landing past the deadline is
                // arbitrated here instead of running out of bounds.
                if pursuit::should_continue(&goal, tokens_now, now_ms)
                    && !pursuit::fires_out_of_bounds(&goal, wake_ms, now_ms)
                {
                    let prompt = pursuit::wait_resume_prompt(&goal, "the wait elapsed");
                    return Self::claim_fire_locked(conn, goal, now_ms, wake_ms, prompt);
                }
                // No runway left — either already spent (iteration / deadline
                // / token cap) or the wake itself lands out of bounds. Arming
                // the timer would only wake into an immediate Block (or, for
                // the out-of-bounds case, run past the user's limit), so
                // arbitrate now. `wait_parked` already established Active
                // status + Active pursuit, so `exhausted_while_active` holds
                // whenever `should_continue` does not.
                //
                // An ALREADY-SPENT budget outranks a PROJECTED out-of-bounds
                // wake: a goal that is both over its token budget and parked
                // past its deadline used to report the deadline, inverting the
                // priority `stop_reason_note` itself establishes (budget >
                // deadline > cap) and telling the user to raise the wrong dial.
                // `!should_continue` is the stronger fact — something is spent
                // NOW — so it is asked first, and `stop_reason_note` then names
                // which of the three it was.
                let note = if !pursuit::should_continue(&goal, tokens_now, now_ms) {
                    pursuit::stop_reason_note(&goal, tokens_now, now_ms)
                } else {
                    pursuit::deadline_reached_note(&goal)
                };
                Self::put_locked(
                    conn,
                    &goal
                        .without_wait(now_ms)
                        .with_status(GoalStatus::Blocked, now_ms)
                        .with_note(Some(note.clone()), now_ms)
                        .with_pending_continuation(None),
                )?;
                return Ok(ContinuationDecision::Exhausted { note });
            }
            // Task barrier: woken externally by `GoalWakeService` on the
            // task's settle event. Exhaustion is arbitrated when the barrier
            // clears, so a goal legitimately waiting is never Blocked here.
            if dirty {
                Self::put_locked(conn, &goal)?;
            }
            return Ok(ContinuationDecision::Idle);
        }

        if pursuit::should_continue(&goal, tokens_now, now_ms) {
            let prompt = pursuit::continuation_prompt(&goal, tokens_now, now_ms);
            Self::claim_fire_locked(conn, goal, now_ms, now_ms, prompt)
        } else if pursuit::exhausted_while_active(&goal, tokens_now, now_ms) {
            let note = pursuit::stop_reason_note(&goal, tokens_now, now_ms);
            Self::put_locked(
                conn,
                &goal
                    .with_status(GoalStatus::Blocked, now_ms)
                    .with_note(Some(note.clone()), now_ms)
                    .with_pending_continuation(None),
            )?;
            Ok(ContinuationDecision::Exhausted { note })
        } else {
            if dirty {
                Self::put_locked(conn, &goal)?;
            }
            Ok(ContinuationDecision::Idle)
        }
    }

    fn claim_fire_locked(
        conn: &rusqlite::Connection,
        goal: Goal,
        now_ms: u64,
        wake_ms: u64,
        prompt: String,
    ) -> Result<ContinuationDecision> {
        let claimed = goal
            .spent_continuation(now_ms)
            .with_pending_continuation(Some(wake_ms));
        Self::put_locked(conn, &claimed)?;
        Ok(ContinuationDecision::Fire {
            claimed: Box::new(claimed),
            delay_ms: wake_ms.saturating_sub(now_ms),
            wake_ms,
            prompt,
        })
    }

    /// True when the live row is still the goal we gated, still awaiting that
    /// gate's verdict. The compare-and-swap predicate behind both post-gate
    /// writes (codex's `expected_goal_id` CAS): the gate is a shell command that
    /// runs for tens of seconds with the session's run slot FREE, so the user can
    /// clear the goal (row deleted), set a new objective (new id), or the model
    /// can move it on — and a blind write-back of the pre-gate snapshot would
    /// resurrect the dead goal and spawn an unattended run for it.
    fn still_awaiting_gate(live: &Goal, expected: &Goal) -> bool {
        live.id == expected.id
            && Self::same_desktop_creation(live, expected)
            && live.status == GoalStatus::Complete
            && live.gate_outcome == crate::goal::GateOutcome::Unchecked
    }

    /// Commit an objective-gate verdict that ends the pursuit (confirmed complete,
    /// or vetoed with no runway left), guarded by `Self::still_awaiting_gate`.
    /// `false` = the goal changed under the gate and the verdict was discarded.
    /// Clears any pending marker so no in-flight continuation can resurrect it.
    pub fn commit_gate_pass(&self, expected: &Goal, next: &Goal) -> Result<bool> {
        let conn = self.lock();
        match Self::get_locked(&conn, &expected.session_id)? {
            Some(live) if Self::still_awaiting_gate(&live, expected) => {
                Self::put_locked(&conn, &next.clone().with_pending_continuation(None))?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// One-shot claim of the "goal settled" watcher notification for this
    /// goal's completion write — the caller pokes `loop_graph` watchers only on
    /// `true`. Mirrors the [`Self::commit_gate_pass`] CAS discipline: the
    /// gate-less Idle arm of the continuation hook re-observes the same
    /// terminal `Complete` row on EVERY later turn of the session, and without
    /// this transition guard each of those turns re-fires a full watcher cron
    /// run (the 60s debounce is the only damper). Keyed on the goal's
    /// `(id, completed_at_ms)` — the instant of the transition INTO
    /// `Complete`, NOT the any-write `updated_at_ms`, so post-completion
    /// field edits (lesson/note appends on a still-Complete goal) cannot
    /// mint a fresh claim. A resumed-then-re-completed goal gets a new
    /// completion instant and fires again. The goal `id` is deterministic
    /// per `(session, objective)` (a same-objective re-set keeps the id), so
    /// the timestamp half of the stamp carries the uniqueness. Legacy rows
    /// persisted before `completed_at_ms` fall back to `updated_at_ms`.
    /// Stale rows for cleared goals are harmless: the next completion's
    /// stamp always differs.
    pub fn try_claim_settle_notify(&self, goal: &Goal) -> Result<bool> {
        let changed = self
            .lock()
            .execute(
                "INSERT INTO settle_notified (session_id, stamp) VALUES (?1, ?2)
                 ON CONFLICT(session_id) DO UPDATE SET stamp = excluded.stamp
                 WHERE stamp != excluded.stamp",
                rusqlite::params![goal.session_id, settle_stamp(goal)],
            )
            .map_err(|e| AlephError::other(format!("goal settle-notify claim: {e}")))?;
        Ok(changed > 0)
    }

    /// Give back a claim from [`Self::try_claim_settle_notify`] that turned out
    /// not to have poked anything.
    ///
    /// The claim is one-shot and the stamp for a still-`Complete` goal never
    /// moves, so spending it on a poke that did not happen (no cron handle
    /// attached yet, `run_job` refused, watcher not pokeable) retired the
    /// victory claim **permanently** for that completion — the paired watcher
    /// never reviewed it, and the inner 60s debounce rollback bought nothing
    /// because no second notification for that stamp could ever occur. Scoped
    /// to our own stamp so a newer completion's claim is never erased; the next
    /// observation of the same terminal row then re-claims and retries.
    pub fn release_settle_notify(&self, goal: &Goal) -> Result<bool> {
        let deleted = self
            .lock()
            .execute(
                "DELETE FROM settle_notified WHERE session_id = ?1 AND stamp = ?2",
                rusqlite::params![goal.session_id, settle_stamp(goal)],
            )
            .map_err(|e| AlephError::other(format!("goal settle-notify release: {e}")))?;
        Ok(deleted > 0)
    }

    /// Claim a continuation for a goal an objective gate just reopened (the caller
    /// supplies the gate-failure prompt). Same CAS guard as
    /// [`Self::commit_gate_pass`], same accounting as
    /// [`Self::try_claim_continuation`]'s `Fire` — spend the iteration, stamp the
    /// pending marker — in one guard. Returns the saved step for the immediate
    /// wake at `now_ms`, or `None` when the goal changed under the gate.
    ///
    /// `expected_origin` is the creator origin the caller resolved when it
    /// claimed `AwaitingGate` and will spawn the continuation with. The gate
    /// runs a shell command (tens of seconds, run slot free): a same-objective
    /// re-set keeps the goal id, so the CAS alone cannot see a replacement that
    /// swapped the origin. The live origin must still be trustworthy and equal
    /// to `expected_origin`, else `None` (the caller drops the run).
    pub fn claim_after_gate_veto(
        &self,
        expected: &Goal,
        reopened: &Goal,
        now_ms: u64,
        expected_origin: Option<&crate::gateway::telecom::TelecomPublicContext>,
    ) -> Result<Option<Goal>> {
        let conn = self.lock();
        match Self::get_locked(&conn, &expected.session_id)? {
            Some(live)
                if Self::still_awaiting_gate(&live, expected)
                    && Self::live_origin_is(&conn, &live, expected_origin)? =>
            {
                let claimed = reopened
                    .clone()
                    .spent_continuation(now_ms)
                    .with_pending_continuation(Some(now_ms));
                Self::put_locked(&conn, &claimed)?;
                Ok(Some(claimed))
            }
            _ => Ok(None),
        }
    }

    /// Block a goal that is still being actively pursued (a continuation run
    /// failed), in one guard: never clobber a goal the failed run had already
    /// marked complete/blocked, or one the user cleared meanwhile. Clears the
    /// pending marker so no in-flight continuation resurrects it, and drops any
    /// wait barrier — a blocked goal is no longer waiting on anything (the wake
    /// service only ever looks at Active goals, so the leftover barrier could
    /// only render as a self-contradictory "parked (waiting)" on a Blocked row).
    /// `false` = there was nothing left to block.
    pub fn block_if_active(&self, session_id: &str, note: &str, now_ms: u64) -> Result<bool> {
        self.block_if_current(session_id, note, now_ms, None)
    }

    fn matches_wake(live: &Goal, expected: Option<(&Goal, Option<u64>)>) -> bool {
        expected.is_none_or(|(goal, marker)| {
            Self::same_step(live, goal) && live.pending_continuation_ms == marker
        })
    }

    pub(crate) fn block_if_current(
        &self,
        session_id: &str,
        note: &str,
        now_ms: u64,
        expected: Option<(&Goal, Option<u64>)>,
    ) -> Result<bool> {
        let conn = self.lock();
        match Self::get_locked(&conn, session_id)? {
            Some(live) if live.is_active() && Self::matches_wake(&live, expected) => {
                Self::put_locked(
                    &conn,
                    &live
                        .with_status(GoalStatus::Blocked, now_ms)
                        .with_note(Some(note.to_string()), now_ms)
                        .without_wait(now_ms)
                        .with_pending_continuation(None),
                )?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Like [`Self::block_if_active`], but scoped to goals whose recovery
    /// actually hung on a crashed autonomous run — used by
    /// `ResumeCoordinator::abandon`. Blocks ONLY an Active-pursuit goal that is
    /// NOT parked on ANY wait barrier: a passive/interactive goal never depends
    /// on the continuation chain (its "recovery" is the user talking again),
    /// and a parked goal — task-barrier OR deadline-timer — is woken by
    /// `GoalWakeService` (`rearm_parked_goals` replays the stored timer marker
    /// on boot), not by the abandoned run. Blocking either would wrongly kill a
    /// healthy pursuit: the wake service filters on `is_active()`, so a blocked
    /// parked goal would be skipped forever with its barrier stranded.
    /// `false` = nothing eligible to block.
    pub fn block_if_abandonable(&self, session_id: &str, note: &str, now_ms: u64) -> Result<bool> {
        let conn = self.lock();
        match Self::get_locked(&conn, session_id)? {
            Some(live)
                if live.is_active()
                    && matches!(live.pursuit, crate::goal::PursuitMode::Active { .. })
                    && !live.has_wait_barrier() =>
            {
                Self::put_locked(
                    &conn,
                    &live
                        .with_status(GoalStatus::Blocked, now_ms)
                        .with_note(Some(note.to_string()), now_ms)
                        .with_pending_continuation(None),
                )?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Retire a goal on a session that is being CLOSED: blocks it from either
    /// non-terminal state (`Active` or `Paused`), never from a terminal one.
    ///
    /// The wider predicate exists for exactly one caller
    /// (`continuation_lifecycle::block_session_goal`) and must not spread.
    /// [`Self::block_if_active`]'s narrower "Active only" is correct where it
    /// is used — a goal a human deliberately paused must not be demoted to
    /// `Blocked` because some unrelated run failed. But when the session
    /// itself is retired (an epoch bump or `sessions.delete`), a `Paused` goal
    /// can never be resumed: arming is refused cross-session
    /// (`GoalTool::reject_remote`) and the owning session no longer exists, so
    /// leaving it Paused only makes `goal(action='list')` advertise a pursuit
    /// nobody can restart — and leaks its welded strategy row forever. The
    /// loop's retirement seam already retires Paused loops for this reason.
    pub fn block_if_not_terminal(&self, session_id: &str, note: &str, now_ms: u64) -> Result<bool> {
        let conn = self.lock();
        match Self::get_locked(&conn, session_id)? {
            Some(live) if matches!(live.status, GoalStatus::Active | GoalStatus::Paused) => {
                Self::put_locked(
                    &conn,
                    &live
                        .with_status(GoalStatus::Blocked, now_ms)
                        .with_note(Some(note.to_string()), now_ms)
                        .without_wait(now_ms)
                        .with_pending_continuation(None),
                )?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Pause a goal that is still being actively pursued, in one guard — the
    /// REVERSIBLE sibling of [`Self::block_if_active`]. Same atomicity and the
    /// same "never clobber a terminal goal" contract; the difference is intent:
    /// `Blocked` means the pursuit hit something it cannot get past and wants
    /// user guidance, `Paused` means a human is holding it deliberately and
    /// will resume it. Clears the pending-continuation marker so no in-flight
    /// continuation resurrects it, exactly as blocking does, and drops any wait
    /// barrier (a held pursuit is not waiting; resume re-parks explicitly if
    /// still needed). `false` = there was nothing active to pause.
    pub fn pause_if_active(&self, session_id: &str, note: &str, now_ms: u64) -> Result<bool> {
        let conn = self.lock();
        match Self::get_locked(&conn, session_id)? {
            Some(live) if live.is_active() => {
                Self::put_locked(
                    &conn,
                    &live
                        .with_status(GoalStatus::Paused, now_ms)
                        .with_note(Some(note.to_string()), now_ms)
                        .without_wait(now_ms)
                        .with_pending_continuation(None),
                )?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Park a goal that is still being actively pursued on a deadline wait
    /// barrier, in one guard — the THIRD sibling of [`Self::block_if_active`]
    /// and [`Self::pause_if_active`], with the same atomicity and the same
    /// "never clobber a terminal goal" contract.
    ///
    /// The difference is intent, and it is the whole point: `Blocked` means
    /// the pursuit hit something it cannot get past, `Paused` means a human is
    /// holding it — and neither is true of a provider rate limit or a network
    /// outage, which the run-failure path used to render as a permanent
    /// verdict. Parking leaves the goal `Active` so the wake pipeline resumes
    /// it, and deliberately does NOT touch the welded strategy: the plan is
    /// still the plan.
    ///
    /// WHICH waker resumes it matters, and is not "whichever one happens to be
    /// around": `post_run` — the only producer that turns a timer barrier into
    /// an armed `tokio` sleep — runs on a run's SUCCESS arm, and this park is
    /// written from the FAILURE arm. The waker that actually covers it is
    /// `GoalWakeService::sweep_once`, which claims an elapsed timer barrier
    /// carrying no pending marker (exactly the row this writes). Do not narrow
    /// that sweep without giving this path another waker.
    ///
    /// Clears the pending-continuation marker (the failed run's marker would
    /// otherwise gate the park's own wake behind the 60s stale grace), exactly
    /// as blocking and pausing do. `false` = nothing active to park.
    pub fn park_if_active(
        &self,
        session_id: &str,
        until_ms: u64,
        reason: &str,
        now_ms: u64,
    ) -> Result<bool> {
        self.park_if_current(session_id, until_ms, reason, now_ms, None)
    }

    pub(crate) fn park_if_current(
        &self,
        session_id: &str,
        until_ms: u64,
        reason: &str,
        now_ms: u64,
        expected: Option<(&Goal, Option<u64>)>,
    ) -> Result<bool> {
        let conn = self.lock();
        match Self::get_locked(&conn, session_id)? {
            Some(live) if live.is_active() && Self::matches_wake(&live, expected) => {
                Self::put_locked(
                    &conn,
                    &live
                        .with_wait_until(until_ms, Some(reason.to_string()), now_ms)
                        .with_pending_continuation(None),
                )?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Kill switch: pause every actively-pursued goal across ALL sessions under
    /// ONE lock guard, returning the session keys actually paused. The bulk
    /// counterpart to [`Self::list_all`] and the goal-side twin of
    /// `LoopRegistry::stop_all`: a goal set on one channel was visible from
    /// anywhere (`goal(action='list')`) but only stoppable from its own session,
    /// so "quiet everything" was not expressible in conversation (R6 / R8).
    ///
    /// Pause, not clear: incident response wants the pursuits held, not their
    /// objectives and accumulated lessons destroyed. Each owner session resumes
    /// its own with `goal(action='update', status='active')`.
    pub fn pause_all_active(&self, note: &str, now_ms: u64) -> Result<Vec<String>> {
        let mut conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT json FROM goals")
            .map_err(|e| AlephError::other(format!("goal pause_all prepare: {e}")))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| AlephError::other(format!("goal pause_all query: {e}")))?;
        let mut active = Vec::new();
        for row in rows {
            let json = row.map_err(|e| AlephError::other(format!("goal pause_all row: {e}")))?;
            // Corrupt rows are skipped, like `get` / `list_all` (fail-safe).
            if let Ok(goal) = serde_json::from_str::<Goal>(&json) {
                if goal.is_active() {
                    active.push(goal);
                }
            }
        }
        drop(stmt);
        let tx = conn
            .transaction()
            .map_err(|e| AlephError::other(format!("goal pause_all tx: {e}")))?;
        let note_opt = Some(note.to_string());
        let mut paused = Vec::with_capacity(active.len());
        for goal in active {
            let session = goal.session_id.clone();
            Self::put_locked(
                &tx,
                &goal
                    .with_status(GoalStatus::Paused, now_ms)
                    .with_note(note_opt.clone(), now_ms)
                    .without_wait(now_ms)
                    .with_pending_continuation(None),
            )?;
            paused.push(session);
        }
        tx.commit()
            .map_err(|e| AlephError::other(format!("goal pause_all commit: {e}")))?;
        Ok(paused)
    }

    /// Deactivation freeze (spec §10): pause every actively-pursued goal
    /// OWNED BY `user_id`, under ONE lock guard. The scoped sibling of
    /// [`Self::pause_all_active`] — same full-scan+filter shape, narrowed by
    /// [`crate::goal::types::Goal::owner_user_id`] instead of taking
    /// everything. Returns the count paused.
    ///
    /// The owner half of the predicate is
    /// [`aleph_protocol::users::owned_by`], shared with the three sibling
    /// sweeps and with [`Self::count_owned_by`] — a legacy goal with
    /// `owner_user_id: None` belongs to nobody and is left untouched by
    /// construction. This is a one-way freeze: reactivating the user does not
    /// auto-resume its goals (spec is silent on auto-resume; each is a
    /// deliberate design choice recorded here rather than a client-side
    /// fallback guess).
    ///
    /// The `is_active()` half is NOT shared with the counter, deliberately:
    /// this reports what the freeze CHANGED, the counter reports what the
    /// principal OWNS. See [`Self::count_owned_by`].
    pub fn pause_all_owned_by(&self, user_id: &str) -> Result<usize> {
        let now_ms = now_ms();
        let mut conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT json FROM goals")
            .map_err(|e| AlephError::other(format!("goal pause_all_owned_by prepare: {e}")))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| AlephError::other(format!("goal pause_all_owned_by query: {e}")))?;
        let mut targets = Vec::new();
        for row in rows {
            let json =
                row.map_err(|e| AlephError::other(format!("goal pause_all_owned_by row: {e}")))?;
            // Corrupt rows are skipped, like `get` / `pause_all_active` (fail-safe).
            if let Ok(goal) = serde_json::from_str::<Goal>(&json) {
                if goal.is_active()
                    && aleph_protocol::users::owned_by(goal.owner_user_id.as_deref(), user_id)
                {
                    targets.push(goal);
                }
            }
        }
        drop(stmt);
        let tx = conn
            .transaction()
            .map_err(|e| AlephError::other(format!("goal pause_all_owned_by tx: {e}")))?;
        let note = format!("Account '{user_id}' was deactivated — pursuit frozen.");
        let count = targets.len();
        for goal in targets {
            Self::put_locked(
                &tx,
                &goal
                    .with_status(GoalStatus::Paused, now_ms)
                    .with_note(Some(note.clone()), now_ms)
                    .without_wait(now_ms)
                    .with_pending_continuation(None),
            )?;
        }
        tx.commit()
            .map_err(|e| AlephError::other(format!("goal pause_all_owned_by commit: {e}")))?;
        Ok(count)
    }

    /// How many goals `user_id` OWNS — the read-only counterpart of
    /// [`Self::pause_all_owned_by`], and the goals leg of `users.get`'s
    /// dossier.
    ///
    /// Same owner predicate ([`aleph_protocol::users::owned_by`]), a
    /// **deliberately different** status filter: the freeze counts
    /// `is_active() && owned` because that is what it changed; this counts
    /// `owned` because the operator about to deactivate somebody needs to see
    /// the paused goal they are about to strand too. Reusing the freeze's
    /// `is_active()` here would silently under-report the preview.
    ///
    /// Corrupt rows are skipped exactly as the sweep skips them, so the two
    /// scan the same population.
    pub fn count_owned_by(&self, user_id: &str) -> Result<usize> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT json FROM goals")
            .map_err(|e| AlephError::other(format!("goal count_owned_by prepare: {e}")))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| AlephError::other(format!("goal count_owned_by query: {e}")))?;
        let mut count = 0usize;
        for row in rows {
            let json =
                row.map_err(|e| AlephError::other(format!("goal count_owned_by row: {e}")))?;
            if let Ok(goal) = serde_json::from_str::<Goal>(&json) {
                if aleph_protocol::users::owned_by(goal.owner_user_id.as_deref(), user_id) {
                    count += 1;
                }
            }
        }
        Ok(count)
    }

    /// Enroll a delegation session in the goal's shared token budget (tree
    /// budget v1), in one guard. First writer wins per member (the join-time
    /// baseline must not be re-stamped by a later delegation to the same
    /// session — that would erase spend already accrued); capped at
    /// [`crate::goal::types::MAX_BUDGET_MEMBERS`]. `false` = not enrolled
    /// (no goal / not active / no budget / self / cap reached) — the
    /// delegation itself proceeds regardless, only the accounting is skipped.
    pub fn register_budget_member(
        &self,
        owner_session: &str,
        member_session: &str,
        member_tokens_now: u64,
        now_ms: u64,
    ) -> Result<bool> {
        use crate::goal::types::{BudgetMember, MAX_BUDGET_MEMBERS};
        if owner_session == member_session {
            return Ok(false); // own session is already the tree's base term.
        }
        let conn = self.lock();
        match Self::get_locked(&conn, owner_session)? {
            Some(mut g) if g.is_active() && g.token_budget.is_some() => {
                if g.budget_members
                    .iter()
                    .any(|m| m.session_id == member_session)
                {
                    return Ok(true); // already enrolled — keep its original baseline.
                }
                if g.budget_members.len() >= MAX_BUDGET_MEMBERS {
                    tracing::warn!(
                        session = %owner_session,
                        cap = MAX_BUDGET_MEMBERS,
                        "goal tree budget: member cap reached; further delegations unaccounted"
                    );
                    return Ok(false);
                }
                g.budget_members.push(BudgetMember {
                    session_id: member_session.to_string(),
                    tokens_at_join: member_tokens_now,
                });
                g.updated_at_ms = now_ms;
                Self::put_locked(&conn, &g)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Supersede a claimed WAIT TIMER whose armed continuation is now stale
    /// (the user explicitly un-parked via `status='active'`, or re-parked with
    /// a fresh `wait_minutes`). Clears `pending_continuation_ms` ONLY when it
    /// still equals `armed_wake` — so the detached sleeping timer task's
    /// `confirm_fire` mismatches and skips, and the un-parking run's own
    /// `post_run` can claim a fresh continuation immediately instead of being
    /// stalled behind the old in-flight marker until the original wake. The
    /// equality guard is what keeps it from ever touching a NORMAL in-flight
    /// continuation (whose `wake_ms` is `now`, not the future barrier
    /// instant). `false` = no stale timer to supersede (never claimed, or
    /// already moved on). Idempotent and lock-atomic.
    pub fn supersede_wait_timer(&self, session_id: &str, armed_wake: u64) -> Result<bool> {
        let conn = self.lock();
        match Self::get_locked(&conn, session_id)? {
            Some(g) if g.pending_continuation_ms == Some(armed_wake) => {
                Self::put_locked(&conn, &g.with_pending_continuation(None))?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Clear an unsatisfied wait barrier (both kinds) on a still-Active goal,
    /// in one guard — but ONLY when the live goal still carries the SAME
    /// barrier the caller observed. A goal that moved on to a different wait
    /// keeps its barrier: the wake that read the old snapshot must not
    /// release the new one (that is how a parked pursuit could resume before
    /// the task it now waits for has settled).
    ///
    /// `expected_task` / `expected_until_ms` are the barrier the caller saw.
    /// The two barrier kinds are mutually exclusive, so exactly one of them
    /// is `Some` on both sides.
    ///
    /// `false` = nothing to clear (goal gone, terminal, barrier already
    /// dropped, or the barrier no longer matches) — the wake is then a
    /// no-op, never a resurrection.
    pub fn clear_wait_barrier(
        &self,
        session_id: &str,
        expected_task: Option<&str>,
        expected_until_ms: Option<u64>,
        now_ms: u64,
    ) -> Result<bool> {
        self.clear_wait_barrier_inner(session_id, expected_task, expected_until_ms, now_ms, None)
    }

    pub(crate) fn clear_observed_wait(&self, goal: &Goal, now_ms: u64) -> Result<bool> {
        self.clear_wait_barrier_inner(
            &goal.session_id,
            goal.waiting_on_task.as_deref(),
            goal.waiting_until_ms,
            now_ms,
            Some(goal),
        )
    }

    fn clear_wait_barrier_inner(
        &self,
        session_id: &str,
        expected_task: Option<&str>,
        expected_until_ms: Option<u64>,
        now_ms: u64,
        expected: Option<&Goal>,
    ) -> Result<bool> {
        let conn = self.lock();
        match Self::get_locked(&conn, session_id)? {
            Some(g)
                if g.is_active()
                    && g.has_wait_barrier()
                    && expected.is_none_or(|goal| Self::same_desktop_creation(&g, goal)) =>
            {
                if g.waiting_on_task.as_deref() != expected_task
                    || g.waiting_until_ms != expected_until_ms
                {
                    return Ok(false);
                }
                Self::put_locked(&conn, &g.without_wait(now_ms))?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Fire-time gate for a claimed continuation: proceed only if the goal is
    /// still `Active`, THIS continuation is still the one on the books
    /// (`wake_ms` matches the pending marker), AND the wall-clock bound has
    /// not elapsed while it waited. The marker is cleared in the same guard —
    /// and so is the TIMER barrier this fire satisfies, on every arm: a wake
    /// that consumed its marker but left its barrier standing is exactly what
    /// `GoalWakeService::sweep_once` claims (see the `Proceed` arm).
    ///
    /// [`FireDecision::Superseded`] (the user cleared/completed the goal, or a
    /// stale-grace re-claim replaced this one) keeps the run from burning a
    /// stale LLM turn. [`FireDecision::OutOfBounds`] additionally Blocks the
    /// goal with the deadline note, because a bound that merely refuses to
    /// fire — with no arbitration — leaves an `Active` goal that nothing will
    /// ever claim again.
    ///
    /// This is NOT the boot re-arm path's only bound —
    /// `GoalWakeService::rearm_parked_goals` runs the identical predicate on
    /// identical inputs microseconds before calling in. What this arm uniquely
    /// catches is a deadline LOWERED while a wake was already armed:
    /// `goal(update, timeout_minutes=…)` preserves `pending_continuation_ms`
    /// through `commit_field_update`, so a shortened deadline reaches the fire
    /// instant with the old timer still sleeping and no claim in between to
    /// re-project it.
    ///
    /// The bound is evaluated at `wake_ms.max(now_ms)` — see
    /// [`pursuit::fires_out_of_bounds`], which asks "would a wake scheduled for
    /// `wake_ms` still be in bounds", the right question at CLAIM time and the
    /// wrong one here. At fire time `wake_ms` is in the past and the fact that
    /// matters is whether NOW is past the deadline; `now >= wake` makes the
    /// `max` collapse to exactly that, matching `should_continue`. (Claim-time
    /// callers have `wake > now`, so their semantics are untouched.)
    pub fn confirm_fire(
        &self,
        session_id: &str,
        wake_ms: u64,
        now_ms: u64,
    ) -> Result<FireDecision> {
        self.confirm_fire_inner(session_id, wake_ms, now_ms, None, None)
    }

    /// [`Self::confirm_fire`] for a run that is about to EXECUTE with
    /// `run_origin` (the creator origin captured at claim time / replay).
    /// The marker alone cannot tell a replaced goal from the claimed one when
    /// the replacement kept the marker, so the live goal's origin must also be
    /// trustworthy and equal to `run_origin`; otherwise `Superseded` and the
    /// marker is left untouched (the run does not execute).
    pub fn confirm_fire_for_origin(
        &self,
        session_id: &str,
        wake_ms: u64,
        now_ms: u64,
        run_origin: Option<&crate::gateway::telecom::TelecomPublicContext>,
    ) -> Result<FireDecision> {
        self.confirm_fire_inner(session_id, wake_ms, now_ms, Some(run_origin), None)
    }

    /// A desktop wake also binds the marker to the creating chat assignment.
    pub(crate) fn confirm_desktop_fire(
        &self,
        goal: &Goal,
        wake_ms: u64,
        now_ms: u64,
        run_origin: Option<&crate::gateway::telecom::TelecomPublicContext>,
    ) -> Result<FireDecision> {
        self.confirm_fire_inner(
            &goal.session_id,
            wake_ms,
            now_ms,
            Some(run_origin),
            Some(goal),
        )
    }

    pub(crate) fn confirm_parked_fire(
        &self,
        goal: &Goal,
        wake_ms: u64,
        now_ms: u64,
    ) -> Result<FireDecision> {
        self.confirm_fire_inner(&goal.session_id, wake_ms, now_ms, None, Some(goal))
    }

    fn confirm_fire_inner(
        &self,
        session_id: &str,
        wake_ms: u64,
        now_ms: u64,
        origin_check: Option<Option<&crate::gateway::telecom::TelecomPublicContext>>,
        expected: Option<&Goal>,
    ) -> Result<FireDecision> {
        let conn = self.lock();
        match Self::get_locked(&conn, session_id)? {
            Some(g)
                if g.is_active()
                    && g.pending_continuation_ms == Some(wake_ms)
                    && expected.is_none_or(|goal| Self::same_step(&g, goal))
                    && match origin_check {
                        Some(expected) => Self::live_origin_is(&conn, &g, expected)?,
                        None => true,
                    } =>
            {
                if pursuit::fires_out_of_bounds(&g, wake_ms.max(now_ms), now_ms) {
                    let note = pursuit::deadline_reached_note(&g);
                    Self::put_locked(
                        &conn,
                        &g.without_wait(now_ms)
                            .with_status(GoalStatus::Blocked, now_ms)
                            .with_note(Some(note.clone()), now_ms)
                            .with_pending_continuation(None),
                    )?;
                    return Ok(FireDecision::OutOfBounds { note });
                }
                // The fire instant is when a TIMER barrier is genuinely
                // satisfied — this run IS its wake — so drop it here, exactly as
                // the `OutOfBounds` sibling above does. Leaving it behind is not
                // cosmetic: from this write until the row's next claim it reads
                // Active + Active pursuit + no task barrier + no marker +
                // elapsed timer, which is precisely the shape
                // `GoalWakeService::sweep_once` claims — for the whole duration
                // of the run this fire just started, and an autonomous turn
                // routinely outlasts the sweep interval. Any tick landing in
                // there claims a second continuation for a goal that is already
                // running (one iteration off the R5 cap, an `AgentBusy`
                // collision plus its re-arm retries, and a "the wait elapsed"
                // prompt for a pursuit that is not parked). It also keeps
                // `render_goal_summary` telling the model "parked (waiting)"
                // through a run it is not parked for.
                //
                // Guarded rather than unconditional, because this arm also fires
                // for a NORMAL continuation (`wake_ms` = the claim's `now`, no
                // barrier of its own): a barrier that is neither this fire's own
                // instant nor yet elapsed belongs to whoever wrote it — a
                // `goal(update, wait_for_task=…)` landing between
                // `commit_field_update` and `supersede_wait_timer` is the one way
                // to get there — and consuming it would discard the model's park.
                let satisfied_timer = g
                    .waiting_until_ms
                    .is_some_and(|until| until == wake_ms || (now_ms != 0 && until <= now_ms));
                let fired = if satisfied_timer {
                    g.without_wait(now_ms)
                } else {
                    g
                };
                Self::put_locked(&conn, &fired.with_pending_continuation(None))?;
                Ok(FireDecision::Proceed)
            }
            _ => Ok(FireDecision::Superseded),
        }
    }

    /// Re-arm a continuation that lost the session run-slot (`AgentBusy`): the
    /// iteration was already spent at claim time, so this re-stamps the pending
    /// marker with a short retry delay WITHOUT spending another one, and the
    /// caller re-spawns the same prompt. Without it a busy collision either
    /// burned the iteration for nothing (the old skip) or permanently blocked the
    /// user's goal (the older still).
    ///
    /// `expected_origin` is the creator origin the caller claimed the step with
    /// and will re-spawn it with. By the time the retry runs, `confirm_fire` has
    /// cleared the pending marker, so a goal the user replaced meanwhile looks
    /// exactly like "ours, ready to re-arm". The safe invariant enforced here:
    /// a retry is re-armed only while the live goal's origin is trustworthy and
    /// EQUAL to the captured one (a same-origin replacement is origin-safe - the
    /// retry inherits the identical public ceiling); any other origin => `Drop`.
    pub fn rearm_after_busy(
        &self,
        session_id: &str,
        now_ms: u64,
        expected_origin: Option<&crate::gateway::telecom::TelecomPublicContext>,
    ) -> Result<RearmDecision> {
        self.rearm_current_after_busy(session_id, now_ms, expected_origin, None)
    }

    /// A desktop retry additionally requires the same goal and saved assignment.
    pub(crate) fn rearm_current_after_busy(
        &self,
        session_id: &str,
        now_ms: u64,
        expected_origin: Option<&crate::gateway::telecom::TelecomPublicContext>,
        desktop_goal: Option<&Goal>,
    ) -> Result<RearmDecision> {
        let conn = self.lock();
        match Self::get_locked(&conn, session_id)? {
            Some(g)
                if g.is_active()
                    && g.pending_continuation_ms.is_none()
                    && desktop_goal.is_none_or(|goal| {
                        Self::same_step(&g, goal)
                            && matches!(g.pursuit, crate::goal::PursuitMode::Active { .. })
                            && !g.has_wait_barrier()
                    })
                    && Self::live_origin_is(&conn, &g, expected_origin)? =>
            {
                let wake_ms = now_ms.saturating_add(BUSY_RETRY_DELAY_MS);
                let stop = if desktop_goal.is_some() {
                    pursuit::fires_out_of_bounds(&g, wake_ms, now_ms)
                        .then(|| pursuit::deadline_reached_note(&g))
                } else {
                    pursuit::exhausted_while_active(&g, 0, now_ms)
                        .then(|| pursuit::stop_reason_note(&g, 0, now_ms))
                };
                if let Some(note) = stop {
                    Self::put_locked(
                        &conn,
                        &g.with_status(GoalStatus::Blocked, now_ms)
                            .with_note(Some(note.clone()), now_ms),
                    )?;
                    return Ok(RearmDecision::Exhausted { note });
                }
                let retry = if desktop_goal.is_some() {
                    g.with_wait_until(wake_ms, Some("retrying the current step".into()), now_ms)
                } else {
                    g
                };
                Self::put_locked(&conn, &retry.with_pending_continuation(Some(wake_ms)))?;
                Ok(RearmDecision::Retry {
                    delay_ms: BUSY_RETRY_DELAY_MS,
                    wake_ms,
                })
            }
            // Goal gone / terminal, or another continuation was claimed meanwhile.
            _ => Ok(RearmDecision::Drop),
        }
    }

    /// Commit a tool-side field update (status / caps / budget / deadline / gate /
    /// lessons / note) under ONE guard, re-reading the fields the CLAIM pipeline
    /// owns and keeping the live ones.
    ///
    /// Ownership split — the tool owns what the user can ask for; the claim
    /// pipeline owns the pursuit's accounting (`continuations_used`, the token
    /// baseline) and its scheduling marker (`pending_continuation_ms`). The tool
    /// computes `next` from a `get` snapshot, so any of those three that moved in
    /// the read→write gap (a claimed continuation firing, a busy re-arm) would be
    /// silently rolled back by a plain `put`: a resurrected stale marker stalls
    /// the next claim for the full 60s stale grace, and a rolled-back counter
    /// hands the pursuit iterations it already spent. Merging by owner makes that
    /// unrepresentable (loop's `commit_field_update` parity, one field wider).
    ///
    /// Lifecycle CAS — `expected_status` is the status in the snapshot the tool
    /// derived `next` from. When the LIVE status no longer matches it, a
    /// concurrent lifecycle transition (exhaustion block, failure block, a
    /// remote pause from another session, a gate-confirmed complete) won the
    /// read→write gap, and writing the snapshot's stale lifecycle cluster back
    /// would RESURRECT the goal: the next post_run would re-block it and push a
    /// duplicate "⏹ cap reached" to the user's channel, or the tool's stale
    /// `Active` would silently undo a deliberate remote pause (loop's
    /// `commit_field_update` keeps live `status`/`stop_reason` for the same
    /// reason). On a mismatch the whole lifecycle cluster (status, note,
    /// gate_outcome, completed_at_ms, wait-barrier fields) is taken from the
    /// live row; the remaining field updates still commit, and the outcome
    /// tells the caller its status write was superseded.
    ///
    /// [`FieldUpdate::Gone`] — a no-op — when the goal vanished since the read,
    /// so the caller reports that honestly instead of silently re-creating it.
    pub fn commit_field_update(
        &self,
        next: &Goal,
        expected_status: GoalStatus,
    ) -> Result<FieldUpdate> {
        let conn = self.lock();
        match Self::get_locked(&conn, &next.session_id)? {
            Some(live) if !Self::same_desktop_creation(&live, next) => Ok(FieldUpdate::Gone),
            Some(live) => {
                let mut merged = next.clone();
                merged.pending_continuation_ms = live.pending_continuation_ms;
                merged.continuations_used = live.continuations_used;
                merged.tokens_at_start = live.tokens_at_start;
                merged.baseline_captured = live.baseline_captured;
                // Enrollment is owned by the delegation seam
                // (`register_budget_member`), not the tool — a member
                // registered between the tool's read and this write must
                // survive it.
                merged.budget_members = live.budget_members;
                // The claiming run's project root is likewise pipeline-owned:
                // a tool update must never roll it back to the snapshot's.
                merged.workspace = live.workspace;
                merged.workspace_evidence = live.workspace_evidence;
                // Owner/scope/author attribution (P1 data isolation; the
                // author is round 11's R-b) is stamped once at creation and
                // never re-derived from a tool snapshot — same ownership rule
                // as `workspace`.
                merged.owner_user_id = live.owner_user_id;
                merged.scope_id = live.scope_id;
                merged.author_user_id = live.author_user_id;
                let outcome = if live.status == expected_status {
                    FieldUpdate::Committed
                } else {
                    // A concurrent lifecycle transition won the gap — keep its
                    // verdict (and the note explaining it) over the snapshot's.
                    merged.status = live.status;
                    merged.note = live.note;
                    merged.gate_outcome = live.gate_outcome;
                    merged.completed_at_ms = live.completed_at_ms;
                    merged.waiting_until_ms = live.waiting_until_ms;
                    merged.waiting_on_task = live.waiting_on_task;
                    merged.waiting_reason = live.waiting_reason;
                    FieldUpdate::StatusSuperseded(live.status)
                };
                Self::put_locked(&conn, &merged)?;
                Ok(outcome)
            }
            None => Ok(FieldUpdate::Gone),
        }
    }

    /// Enumerate all stored goals (one row per session). Corrupt rows are
    /// skipped (fail-safe, mirroring `get`). Used by the dream lessons-promotion
    /// stage to sweep lessons into long-term memory.
    pub fn list_all(&self) -> Result<Vec<Goal>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT json FROM goals")
            .map_err(|e| AlephError::other(format!("goal list_all prepare: {e}")))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| AlephError::other(format!("goal list_all query: {e}")))?;
        let mut goals = Vec::new();
        for row in rows {
            let json = row.map_err(|e| AlephError::other(format!("goal list_all row: {e}")))?;
            if let Ok(goal) = serde_json::from_str::<Goal>(&json) {
                goals.push(goal); // corrupt rows skipped, like `get`.
            }
        }
        Ok(goals)
    }
}

/// The settle-notify stamp: a per-completion key so the watcher can claim
/// exactly once per genuine transition INTO `Complete`.
///
/// Two arms, deliberately distinct:
///
/// 1. `completed_at_ms` set: stamps the goal + the completion instant. Each
///    fresh transition INTO `Complete` (a `Complete → Active → Complete`
///    reset cycle) bumps `completed_at_ms`, so a renewed completion mints a
///    new stamp and the watcher fires again — the documented behaviour.
///
/// 2. `completed_at_ms` is `None` (legacy rows persisted before the field
///    landed): stamps a stable `legacy@<id>` key. Falling back to
///    `updated_at_ms` would be wrong — every `with_note` /
///    `with_lesson_appended` bumps `updated_at_ms`, so the stamp would change
///    on any tool-side edit and `try_claim_settle_notify`'s `WHERE stamp !=
///    excluded.stamp` would re-fire on a completion that already settled.
///    The legacy arm therefore fires settle-notify exactly once per goal
///    (the first claim wins, subsequent claims see the same stamp and
///    return `changed=0`). New `Complete` goals always carry
///    `completed_at_ms` — see [`GoalStatus`]`'s `(false, true)` transition
///    in [`types::Goal::with_status`] — so this arm only governs upgrades.
fn settle_stamp(goal: &Goal) -> String {
    match goal.completed_at_ms {
        Some(ms) => format!("{}@{}", goal.id, ms),
        None => format!("legacy@{}", goal.id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::goal::types::{Goal, GoalStatus};

    fn temp_store() -> (GoalStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = GoalStore::open(&dir.path().join("goals.db")).unwrap();
        (store, dir)
    }

    #[test]
    fn timer_barrier_claims_an_exact_wake_and_spends_the_iteration() {
        use crate::goal::PursuitMode;
        let (store, _d) = temp_store();
        let g = Goal::new("sess-wait", "obj", 0, 1_000)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 })
            .with_wait_until(61_000, Some("cooldown".into()), 1_000);
        store.put_without_origin(&g).unwrap();

        let ContinuationDecision::Fire {
            delay_ms,
            wake_ms,
            prompt,
            claimed,
        } = store
            .try_claim_continuation("sess-wait", None, 1_000, false, None)
            .unwrap()
        else {
            panic!("a parked timer barrier must claim its wake");
        };
        assert_eq!(wake_ms, 61_000);
        assert_eq!(delay_ms, 60_000);
        assert_eq!(claimed.continuations_used, 1);
        assert!(prompt.contains("wait elapsed"), "got: {prompt}");

        let live = store.get("sess-wait").unwrap().unwrap();
        assert_eq!(
            live.continuations_used, 1,
            "the wake run costs an iteration"
        );
        assert_eq!(live.pending_continuation_ms, Some(61_000));

        // While the timer sleeps, further claims stay Idle (fresh pending
        // marker in the future).
        assert!(matches!(
            store
                .try_claim_continuation("sess-wait", None, 30_000, false, None)
                .unwrap(),
            ContinuationDecision::Idle
        ));

        // Fire-time confirm matches the stored marker, and consumes the barrier
        // it fires on (`confirm_fire_consumes_the_timer_barrier_it_just_fired`).
        assert_eq!(
            store.confirm_fire("sess-wait", 61_000, 61_000).unwrap(),
            FireDecision::Proceed
        );
        let ContinuationDecision::Fire { delay_ms, .. } = store
            .try_claim_continuation("sess-wait", None, 62_000, false, None)
            .unwrap()
        else {
            panic!("post-wake claim proceeds normally");
        };
        assert_eq!(delay_ms, 0, "normal continuation after the barrier elapsed");
        let live = store.get("sess-wait").unwrap().unwrap();
        assert!(!live.has_wait_barrier(), "elapsed barrier lazily cleared");
    }

    #[test]
    fn supersede_wait_timer_unparks_an_armed_claim() {
        use crate::goal::PursuitMode;
        let (store, _d) = temp_store();
        let g = Goal::new("sess-unpark", "obj", 0, 1_000)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 })
            .with_wait_until(61_000, None, 1_000);
        store.put_without_origin(&g).unwrap();
        // Parking run's post_run claims the timer (pending marker = wake).
        let ContinuationDecision::Fire { wake_ms, .. } = store
            .try_claim_continuation("sess-unpark", None, 1_000, false, None)
            .unwrap()
        else {
            panic!("timer claim");
        };
        assert_eq!(wake_ms, 61_000);
        assert_eq!(
            store
                .get("sess-unpark")
                .unwrap()
                .unwrap()
                .pending_continuation_ms,
            Some(61_000)
        );

        // User un-parks: clears the barrier (tool) then supersedes the armed
        // marker. Without the supersede the next claim would gate on the future
        // pending marker and stay Idle until the ORIGINAL wake.
        assert!(store
            .clear_wait_barrier("sess-unpark", None, Some(61_000), 2_000)
            .unwrap());
        assert!(store.supersede_wait_timer("sess-unpark", 61_000).unwrap());
        assert_eq!(
            store
                .get("sess-unpark")
                .unwrap()
                .unwrap()
                .pending_continuation_ms,
            None,
            "the stale timer marker was cleared"
        );
        // Now the un-parking run's post_run claims a fresh IMMEDIATE continuation.
        let ContinuationDecision::Fire { delay_ms, .. } = store
            .try_claim_continuation("sess-unpark", None, 2_000, false, None)
            .unwrap()
        else {
            panic!("un-parked pursuit must resume immediately, not wait out the old wake");
        };
        assert_eq!(delay_ms, 0);

        // supersede is a precise CAS: a non-matching wake value is a no-op.
        assert!(!store.supersede_wait_timer("sess-unpark", 999_999).unwrap());
    }

    #[test]
    fn timer_barrier_with_no_runway_blocks_instead_of_parking_forever() {
        use crate::goal::PursuitMode;
        let (store, _d) = temp_store();
        // Iteration cap already spent, then a timer park is requested.
        let mut g = Goal::new("sess-noroom", "obj", 0, 1_000)
            .with_pursuit(PursuitMode::Active { max_iterations: 2 })
            .with_wait_until(61_000, Some("cooldown".into()), 1_000);
        g.continuations_used = 2; // exhausted
        store.put_without_origin(&g).unwrap();
        // A parked timer with no runway must Block now, not arm a timer that
        // would only wake into an immediate Block.
        let ContinuationDecision::Exhausted { note } = store
            .try_claim_continuation("sess-noroom", None, 1_000, false, None)
            .unwrap()
        else {
            panic!("exhausted timer park must block, not park forever");
        };
        assert!(note.contains("iteration cap"), "got: {note}");
        let live = store.get("sess-noroom").unwrap().unwrap();
        assert_eq!(live.status, GoalStatus::Blocked);
        assert!(!live.has_wait_barrier(), "barrier cleared on the block");
    }

    #[test]
    fn a_timer_park_whose_wake_lands_past_the_deadline_is_arbitrated_not_armed() {
        use crate::goal::PursuitMode;
        let (store, _d) = temp_store();
        // Deadline at 30_000; the model parks until 200_000. Claiming at 1_000
        // the goal is still inside its deadline, so `should_continue` alone said
        // "arm the timer" — and the wake would have executed 170s past the bound.
        let g = Goal::new("sess-oob", "obj", 0, 1_000)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 })
            .with_deadline_ms(Some(30_000))
            .with_wait_until(200_000, Some("long cooldown".into()), 1_000);
        store.put_without_origin(&g).unwrap();

        let ContinuationDecision::Exhausted { note } = store
            .try_claim_continuation("sess-oob", None, 1_000, false, None)
            .unwrap()
        else {
            panic!("a wake landing past the deadline must be arbitrated, not armed");
        };
        assert!(note.contains("wall-clock"), "got: {note}");

        let live = store.get("sess-oob").unwrap().unwrap();
        assert_eq!(live.status, GoalStatus::Blocked);
        assert!(
            !live.has_wait_barrier(),
            "the barrier is dropped with the block"
        );
        assert_eq!(live.pending_continuation_ms, None, "no timer left armed");
        assert_eq!(
            live.continuations_used, 0,
            "arbitration spends no iteration — nothing ran"
        );
    }

    #[test]
    fn an_already_spent_budget_outranks_a_projected_out_of_bounds_wake() {
        use crate::goal::PursuitMode;
        let (store, _d) = temp_store();
        // Both conditions hold at once: the token budget is ALREADY spent, and
        // the parked wake would ALSO land past the deadline. The arbitration
        // used to report the deadline, inverting the priority
        // `stop_reason_note` establishes (budget > deadline > cap) and sending
        // the user to raise `timeout_minutes` when the budget is what ran out.
        let g = Goal::new("sess-both", "obj", 0, 1_000)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 })
            .with_budget(Some(100))
            .with_baseline(1_000, 1_000)
            .with_deadline_ms(Some(30_000))
            .with_wait_until(200_000, None, 1_000);
        store.put_without_origin(&g).unwrap();

        let ContinuationDecision::Exhausted { note } = store
            .try_claim_continuation("sess-both", Some(9_999), 1_000, false, None)
            .unwrap()
        else {
            panic!("a parked timer with no runway must arbitrate");
        };
        assert!(
            note.contains("token budget"),
            "the spent budget is the binding stop, not the projected wake; got: {note}"
        );
    }

    #[test]
    fn a_timer_park_inside_the_deadline_still_arms_normally() {
        use crate::goal::PursuitMode;
        let (store, _d) = temp_store();
        let g = Goal::new("sess-ib", "obj", 0, 1_000)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 })
            .with_deadline_ms(Some(300_000))
            .with_wait_until(61_000, None, 1_000);
        store.put_without_origin(&g).unwrap();
        let ContinuationDecision::Fire { wake_ms, .. } = store
            .try_claim_continuation("sess-ib", None, 1_000, false, None)
            .unwrap()
        else {
            panic!("an in-bounds wake must still arm");
        };
        assert_eq!(wake_ms, 61_000);
    }

    #[test]
    fn a_parked_timer_is_always_either_runnable_or_exhausted() {
        use crate::goal::pursuit;
        use crate::goal::PursuitMode;
        // Locks the invariant the Timer arm relies on: `wait_parked` already
        // requires Active status + Active pursuit, which are exactly the two
        // extra conditions `exhausted_while_active` adds on top of
        // `!should_continue`. If a future edit relaxes `wait_parked`, this fails
        // instead of silently resurrecting a dead fall-through branch.
        let g = Goal::new("s", "obj", 0, 0)
            .with_pursuit(PursuitMode::Active { max_iterations: 1 })
            .with_wait_until(90_000, None, 0)
            .spent_continuation(0); // iteration cap now spent
        let Some(pursuit::WaitPark::Timer { .. }) = pursuit::wait_parked(&g, 1_000) else {
            panic!("expected a timer park");
        };
        assert!(!pursuit::should_continue(&g, 0, 1_000));
        assert!(
            pursuit::exhausted_while_active(&g, 0, 1_000),
            "a parked timer with no runway must read as exhausted"
        );
    }

    #[test]
    fn task_barrier_parks_idle_until_cleared() {
        use crate::goal::PursuitMode;
        let (store, _d) = temp_store();
        let g = Goal::new("sess-task", "obj", 0, 1_000)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 })
            .with_wait_on_task("task-42".into(), None, 1_000);
        store.put_without_origin(&g).unwrap();

        assert!(matches!(
            store
                .try_claim_continuation("sess-task", None, 999_999, false, None)
                .unwrap(),
            ContinuationDecision::Idle
        ));
        let live = store.get("sess-task").unwrap().unwrap();
        assert_eq!(live.continuations_used, 0, "parking spends nothing");

        // The wake service clears the barrier, then the claim proceeds.
        assert!(store
            .clear_wait_barrier("sess-task", Some("task-42"), None, 2_000)
            .unwrap());
        assert!(matches!(
            store
                .try_claim_continuation("sess-task", None, 2_000, false, None)
                .unwrap(),
            ContinuationDecision::Fire { .. }
        ));
        // Second clear is a no-op (CAS honesty).
        assert!(!store
            .clear_wait_barrier("sess-task", Some("task-42"), None, 3_000)
            .unwrap());
    }

    #[test]
    fn budget_member_enrollment_is_first_writer_wins_and_gated() {
        use crate::goal::PursuitMode;
        let (store, _d) = temp_store();
        // No goal → not enrolled.
        assert!(!store
            .register_budget_member("sess-tree", "agent:child:main", 100, 1)
            .unwrap());
        // Budgeted active goal → enrolled once, baseline kept on re-register.
        let g = Goal::new("sess-tree", "obj", 0, 1)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 })
            .with_budget(Some(10_000));
        store.put_without_origin(&g).unwrap();
        assert!(store
            .register_budget_member("sess-tree", "agent:child:main", 100, 2)
            .unwrap());
        assert!(store
            .register_budget_member("sess-tree", "agent:child:main", 999, 3)
            .unwrap());
        let live = store.get("sess-tree").unwrap().unwrap();
        assert_eq!(live.budget_members.len(), 1);
        assert_eq!(
            live.budget_members[0].tokens_at_join, 100,
            "re-registration must not re-stamp the join baseline"
        );
        // Self-enrollment is refused (own session is the tree's base term).
        assert!(!store
            .register_budget_member("sess-tree", "sess-tree", 0, 4)
            .unwrap());
        // Unbudgeted goal → not enrolled.
        store
            .put_without_origin(&Goal::new("sess-plain", "obj", 0, 1))
            .unwrap();
        assert!(!store
            .register_budget_member("sess-plain", "agent:child:main", 0, 5)
            .unwrap());
    }

    #[test]
    fn commit_field_update_preserves_live_budget_members() {
        let (store, _d) = temp_store();
        let g = Goal::new("sess-merge", "obj", 0, 1).with_budget(Some(10_000));
        store.put_without_origin(&g).unwrap();
        // Tool snapshots the goal, then a delegation enrolls a member.
        let tool_snapshot = store.get("sess-merge").unwrap().unwrap();
        assert!(store
            .register_budget_member("sess-merge", "agent:child:main", 42, 2)
            .unwrap());
        // Tool commits its (member-less) snapshot — the live member survives.
        let snap_status = tool_snapshot.status;
        let next = tool_snapshot.with_note(Some("tool note".into()), 3);
        assert_eq!(
            store.commit_field_update(&next, snap_status).unwrap(),
            FieldUpdate::Committed
        );
        let live = store.get("sess-merge").unwrap().unwrap();
        assert_eq!(live.budget_members.len(), 1, "enrollment owned by the seam");
        assert_eq!(live.note.as_deref(), Some("tool note"));
    }

    #[test]
    fn clear_wait_barrier_never_touches_terminal_goals() {
        let (store, _d) = temp_store();
        let g = Goal::new("sess-done", "obj", 0, 0)
            .with_wait_on_task("t".into(), None, 1)
            .with_status(GoalStatus::Complete, 2);
        store.put_without_origin(&g).unwrap();
        assert!(!store
            .clear_wait_barrier("sess-done", Some("t"), None, 3)
            .unwrap());
        assert_eq!(
            store.get("sess-done").unwrap().unwrap().status,
            GoalStatus::Complete
        );
    }

    #[test]
    fn a_goal_that_moved_on_keeps_its_new_wait_barrier() {
        let (store, _d) = temp_store();
        // The goal waits on task A, then is re-pointed at task B.
        store
            .put_without_origin(&Goal::new("sess-1", "obj", 0, 0).with_wait_on_task(
                "a".into(),
                None,
                1,
            ))
            .unwrap();
        store
            .put_without_origin(&Goal::new("sess-1", "obj", 0, 0).with_wait_on_task(
                "b".into(),
                None,
                1,
            ))
            .unwrap();

        // The stale wake (which observed task A) must not release task B.
        assert!(!store
            .clear_wait_barrier("sess-1", Some("a"), None, 2)
            .unwrap());
        let live = store.get("sess-1").unwrap().unwrap();
        assert!(live.has_wait_barrier(), "B's barrier must survive A's wake");
        assert_eq!(live.waiting_on_task.as_deref(), Some("b"));

        // The current wake (which observed task B) clears it.
        assert!(store
            .clear_wait_barrier("sess-1", Some("b"), None, 3)
            .unwrap());
        assert!(!store.get("sess-1").unwrap().unwrap().has_wait_barrier());
    }

    #[test]
    fn put_get_roundtrip() {
        let (store, _d) = temp_store();
        let g = Goal::new("sess-1", "Do the thing", 0, 0);
        store.put_without_origin(&g).unwrap();
        let got = store.get("sess-1").unwrap().unwrap();
        assert_eq!(got.objective, "Do the thing");
        assert_eq!(got.status, GoalStatus::Active);
    }

    #[test]
    fn put_replaces_existing_for_same_session() {
        let (store, _d) = temp_store();
        store
            .put_without_origin(&Goal::new("sess-1", "first", 0, 0))
            .unwrap();
        store
            .put_without_origin(&Goal::new("sess-1", "second", 0, 0))
            .unwrap();
        let got = store.get("sess-1").unwrap().unwrap();
        assert_eq!(got.objective, "second", "one active goal per session");
    }

    #[test]
    fn get_missing_is_none() {
        let (store, _d) = temp_store();
        assert!(store.get("nope").unwrap().is_none());
    }

    #[test]
    fn delete_removes_row() {
        let (store, _d) = temp_store();
        store
            .put_without_origin(&Goal::new("sess-1", "x", 0, 0))
            .unwrap();
        store.delete("sess-1").unwrap();
        assert!(store.get("sess-1").unwrap().is_none());
    }

    #[test]
    fn list_all_returns_every_session_goal() {
        let (store, _d) = temp_store();
        store
            .put_without_origin(&Goal::new("sess-1", "a", 0, 0))
            .unwrap();
        store
            .put_without_origin(&Goal::new("sess-2", "b", 0, 0))
            .unwrap();
        let all = store.list_all().unwrap();
        assert_eq!(all.len(), 2);
        let mut objs: Vec<&str> = all.iter().map(|g| g.objective.as_str()).collect();
        objs.sort_unstable();
        assert_eq!(objs, vec!["a", "b"]);
    }

    #[test]
    fn list_all_empty_when_no_goals() {
        let (store, _d) = temp_store();
        assert!(store.list_all().unwrap().is_empty());
    }

    // ---- the atomic continuation claim -------------------------------------

    use crate::goal::types::{GateOutcome, PursuitMode};

    fn pursuing(session: &str, max: u32) -> Goal {
        Goal::new(session, "obj", 0, 0).with_pursuit(PursuitMode::Active {
            max_iterations: max,
        })
    }

    fn desktop_pursuit(max: u32) -> Goal {
        let session =
            crate::routing::session_key::SessionKey::desktop_chat("main", "goal").to_key_string();
        let mut goal = pursuing(&session, max);
        goal.handoff = Some(crate::session::events::RunHandoff {
            input: crate::session::events::HandoffInput::Unverified,
            agent_id: "second".into(),
            revision: 1,
            owner_user_id: "alice".into(),
            seed_turn_id: None,
        });
        goal
    }

    fn claimed_desktop_timer() -> Goal {
        desktop_pursuit(1)
            .spent_continuation(1_000)
            .with_wait_until(2_000, None, 1_000)
            .with_pending_continuation(Some(2_000))
    }

    #[test]
    fn desktop_goal_busy_step_cannot_retry_after_the_next_step_fires() {
        let (store, _dir) = temp_store();
        let peek = desktop_pursuit(2);
        let session = &peek.session_id;
        store.put_with_origin(&peek, None).unwrap();
        // Both turns read before either claims, and their wake timestamps collide.
        let claim = || {
            let BoundClaim::Claimed {
                decision:
                    ContinuationDecision::Fire {
                        claimed, wake_ms, ..
                    },
                ..
            } = store
                .try_claim_continuation_bound(&peek, None, 2_000, false, None)
                .unwrap()
            else {
                panic!("each turn should claim one iteration");
            };
            (claimed, wake_ms)
        };
        let (first, wake_ms) = claim();
        assert_eq!(first.continuations_used, 1);
        assert_eq!(
            store
                .confirm_desktop_fire(&first, wake_ms, wake_ms, None)
                .unwrap(),
            FireDecision::Proceed
        );
        let (second, wake_ms) = claim();
        assert_eq!(second.continuations_used, 2);
        assert_eq!(
            store
                .confirm_desktop_fire(&first, wake_ms, wake_ms, None)
                .unwrap(),
            FireDecision::Superseded
        );
        assert_eq!(
            store
                .confirm_desktop_fire(&second, wake_ms, wake_ms, None)
                .unwrap(),
            FireDecision::Proceed
        );
        assert_eq!(
            store
                .rearm_current_after_busy(session, 2_002, None, Some(&first))
                .unwrap(),
            RearmDecision::Drop
        );
        assert!(!store
            .block_if_current(session, "stale", 2_003, Some((&first, None)))
            .unwrap());
        assert!(store
            .block_if_current(session, "failed", 2_003, Some((&second, None)))
            .unwrap());
        let blocked = store.get(session).unwrap().unwrap();
        assert_eq!(blocked.status, GoalStatus::Blocked);
        assert!(!blocked.has_wait_barrier());
    }

    #[test]
    fn desktop_goal_gate_veto_can_retry_the_reopened_step() {
        let (store, _dir) = temp_store();
        let gated = desktop_pursuit(2)
            .spent_continuation(1_000)
            .with_status(GoalStatus::Complete, 2_000)
            .with_pending_continuation(Some(2_000));
        store.put_with_origin(&gated, None).unwrap();
        let reopened = pursuit::reopen_after_gate_failure(&gated, "failed", 0, 2_001);
        let claimed = store
            .claim_after_gate_veto(&gated, &reopened, 2_001, None)
            .unwrap()
            .unwrap();
        assert_eq!(claimed.continuations_used, 2);
        assert_eq!(
            store
                .confirm_desktop_fire(&claimed, 2_001, 2_001, None)
                .unwrap(),
            FireDecision::Proceed
        );
        assert!(matches!(
            store
                .rearm_current_after_busy(&claimed.session_id, 2_002, None, Some(&claimed))
                .unwrap(),
            RearmDecision::Retry { .. }
        ));
    }

    #[test]
    fn desktop_goal_due_retry_survives_another_claim_and_store_reopen() {
        let (store, dir) = temp_store();
        let goal = claimed_desktop_timer();
        let session = &goal.session_id;
        store.put_with_origin(&goal, None).unwrap();
        assert_eq!(
            store
                .confirm_desktop_fire(&goal, 2_000, 2_000, None)
                .unwrap(),
            FireDecision::Proceed
        );
        let RearmDecision::Retry { wake_ms, .. } = store
            .rearm_current_after_busy(session, 2_001, None, Some(&goal))
            .unwrap()
        else {
            panic!("the last step should retry");
        };
        assert_eq!(
            store
                .try_claim_continuation(session, None, wake_ms + 1, false, None)
                .unwrap(),
            ContinuationDecision::Idle
        );
        drop(store);
        let reopened = GoalStore::open(&dir.path().join("goals.db")).unwrap();
        let saved = reopened.get(session).unwrap().unwrap();
        assert_eq!(saved.waiting_until_ms, Some(wake_ms));
        assert_eq!(saved.pending_continuation_ms, Some(wake_ms));
        assert_eq!(saved.continuations_used, 1);
        assert_eq!(
            reopened
                .confirm_desktop_fire(&saved, wake_ms, wake_ms + 2, None)
                .unwrap(),
            FireDecision::Proceed
        );
        assert!(!reopened.get(session).unwrap().unwrap().has_wait_barrier());
    }

    #[test]
    fn desktop_goal_retry_respects_the_deadline_and_a_new_wait() {
        let (store, _dir) = temp_store();
        let goal = claimed_desktop_timer().with_deadline_ms(Some(3_000));
        let session = &goal.session_id;
        store.put_with_origin(&goal, None).unwrap();
        assert_eq!(
            store
                .confirm_desktop_fire(&goal, 2_000, 2_000, None)
                .unwrap(),
            FireDecision::Proceed
        );
        let fired = store.get(session).unwrap().unwrap();
        let waiting = fired
            .clone()
            .with_wait_on_task("new task".into(), None, 2_005);
        store.put_with_origin(&waiting, None).unwrap();
        assert_eq!(
            store
                .rearm_current_after_busy(session, 2_010, None, Some(&goal))
                .unwrap(),
            RearmDecision::Drop
        );
        assert_eq!(store.get(session).unwrap(), Some(waiting));

        store.put_with_origin(&fired, None).unwrap();
        assert_eq!(
            store
                .rearm_current_after_busy(session, 2_010, None, Some(&goal))
                .unwrap(),
            RearmDecision::Exhausted {
                note: pursuit::deadline_reached_note(&goal)
            }
        );
        let blocked = store.get(session).unwrap().unwrap();
        assert_eq!(blocked.status, GoalStatus::Blocked);
        assert!(blocked.pending_continuation_ms.is_none());
    }

    #[test]
    fn replaced_desktop_goal_keeps_its_own_wait_marker_and_admission() {
        let (store, _dir) = temp_store();
        let first = claimed_desktop_timer();
        let session = first.session_id.clone();
        let mut replacement = first.clone();
        replacement.handoff.as_mut().unwrap().revision = 3;
        store.put_with_origin(&replacement, None).unwrap();
        assert!(!store.clear_observed_wait(&first, 2_000).unwrap());
        assert_eq!(
            store
                .confirm_desktop_fire(&first, 2_000, 2_000, None)
                .unwrap(),
            FireDecision::Superseded
        );
        assert_eq!(
            store
                .commit_field_update(&first, GoalStatus::Active)
                .unwrap(),
            FieldUpdate::Gone
        );
        assert_eq!(store.get(&session).unwrap(), Some(replacement.clone()));
        assert_eq!(
            store
                .confirm_desktop_fire(&replacement, 2_000, 2_000, None)
                .unwrap(),
            FireDecision::Proceed
        );
        assert_eq!(
            store
                .rearm_current_after_busy(&session, 2_010, None, Some(&first))
                .unwrap(),
            RearmDecision::Drop
        );
        assert!(!store
            .block_if_current(&session, "stale", 2_010, Some((&first, None)))
            .unwrap());
        let RearmDecision::Retry { wake_ms, .. } = store
            .rearm_current_after_busy(&session, 2_010, None, Some(&replacement))
            .unwrap()
        else {
            panic!("the replacement should retry its own step");
        };
        assert!(store.pause_if_active(&session, "stopped", 2_020).unwrap());
        assert_eq!(
            store
                .confirm_desktop_fire(&replacement, wake_ms, wake_ms, None)
                .unwrap(),
            FireDecision::Superseded
        );
    }

    #[test]
    fn claim_fires_once_then_gates_until_the_continuation_lands() {
        let (store, _d) = temp_store();
        store.put_without_origin(&pursuing("s", 5)).unwrap();

        let first = store
            .try_claim_continuation("s", None, 1_000, false, None)
            .unwrap();
        let ContinuationDecision::Fire { wake_ms, .. } = first else {
            panic!("expected Fire, got {first:?}");
        };
        assert_eq!(store.get("s").unwrap().unwrap().continuations_used, 1);

        // A second run completing while that continuation is in flight must NOT
        // claim another one (and must not spend another iteration).
        assert_eq!(
            store
                .try_claim_continuation("s", None, 1_100, false, None)
                .unwrap(),
            ContinuationDecision::Idle
        );
        assert_eq!(store.get("s").unwrap().unwrap().continuations_used, 1);

        // Once the claimed continuation fires, the chain is free to continue.
        assert_eq!(
            store.confirm_fire("s", wake_ms, wake_ms).unwrap(),
            FireDecision::Proceed
        );
        assert!(matches!(
            store
                .try_claim_continuation("s", None, 1_200, false, None)
                .unwrap(),
            ContinuationDecision::Fire { .. }
        ));
        assert_eq!(store.get("s").unwrap().unwrap().continuations_used, 2);
    }

    #[test]
    fn a_dead_claim_self_heals_past_the_stale_grace() {
        let (store, _d) = temp_store();
        store.put_without_origin(&pursuing("s", 5)).unwrap();
        let ContinuationDecision::Fire { wake_ms, .. } = store
            .try_claim_continuation("s", None, 1_000, false, None)
            .unwrap()
        else {
            panic!("expected Fire");
        };
        // The spawned task died (daemon crash / panic) — its marker would block
        // the pursuit forever without the grace.
        let past_grace = wake_ms + PENDING_STALE_GRACE_MS + 1;
        assert!(matches!(
            store
                .try_claim_continuation("s", None, past_grace, false, None)
                .unwrap(),
            ContinuationDecision::Fire { .. }
        ));
        // …and the dead task's own fire is then refused (its wake is superseded).
        assert_eq!(
            store.confirm_fire("s", wake_ms, wake_ms).unwrap(),
            FireDecision::Superseded
        );
    }

    #[test]
    fn confirm_fire_refuses_a_goal_that_ended_during_the_delay() {
        let (store, _d) = temp_store();
        store.put_without_origin(&pursuing("s", 5)).unwrap();
        let ContinuationDecision::Fire { wake_ms, .. } = store
            .try_claim_continuation("s", None, 1_000, false, None)
            .unwrap()
        else {
            panic!("expected Fire");
        };
        // User cleared the goal while the continuation waited out a busy retry.
        store.delete("s").unwrap();
        assert_eq!(
            store.confirm_fire("s", wake_ms, wake_ms).unwrap(),
            FireDecision::Superseded,
            "a ghost run must not execute against a goal that no longer exists"
        );
    }

    #[test]
    fn rearm_after_busy_retries_the_same_step_without_spending_another() {
        let (store, _d) = temp_store();
        store.put_without_origin(&pursuing("s", 5)).unwrap();
        let ContinuationDecision::Fire { wake_ms, .. } = store
            .try_claim_continuation("s", None, 1_000, false, None)
            .unwrap()
        else {
            panic!("expected Fire");
        };
        assert_eq!(
            store.confirm_fire("s", wake_ms, wake_ms).unwrap(),
            FireDecision::Proceed
        ); // fired, then AgentBusy
        let decision = store.rearm_after_busy("s", 2_000, None).unwrap();
        let RearmDecision::Retry { delay_ms, wake_ms } = decision else {
            panic!("expected Retry, got {decision:?}");
        };
        assert_eq!(delay_ms, BUSY_RETRY_DELAY_MS);
        let g = store.get("s").unwrap().unwrap();
        assert_eq!(g.continuations_used, 1, "the retry must not cost a step");
        assert_eq!(g.pending_continuation_ms, Some(wake_ms));
        // The re-armed step is gated against fan-out exactly like a fresh claim.
        assert_eq!(
            store
                .try_claim_continuation("s", None, 2_100, false, None)
                .unwrap(),
            ContinuationDecision::Idle
        );
    }

    #[test]
    fn exhausted_claim_blocks_the_goal_with_its_reason() {
        let (store, _d) = temp_store();
        let mut g = pursuing("s", 2);
        g.continuations_used = 2;
        store.put_without_origin(&g).unwrap();
        let ContinuationDecision::Exhausted { note } = store
            .try_claim_continuation("s", None, 1_000, false, None)
            .unwrap()
        else {
            panic!("expected Exhausted");
        };
        assert!(note.contains("iteration cap"));
        let stored = store.get("s").unwrap().unwrap();
        assert_eq!(stored.status, GoalStatus::Blocked);
        assert_eq!(stored.note.as_deref(), Some(note.as_str()));
    }

    #[test]
    fn awaiting_gate_stamps_an_in_flight_marker_and_dedups_a_second_gate() {
        let (store, _d) = temp_store();
        let g = pursuing("s", 5).with_status(GoalStatus::Complete, 1);
        store.put_without_origin(&g).unwrap();

        // First claim: arbitrate the gate, stamping an in-flight marker. Gate
        // arbitration owns the terminal transition, so the iteration is NOT
        // spent and the status is untouched — only the marker moves.
        let d = store
            .try_claim_continuation("s", None, 1_000, true, None)
            .unwrap();
        assert!(matches!(d, ContinuationDecision::AwaitingGate(_)));
        let stored = store.get("s").unwrap().unwrap();
        assert_eq!(stored.pending_continuation_ms, Some(1_000));
        assert_eq!(stored.status, GoalStatus::Complete);
        assert_eq!(stored.continuations_used, g.continuations_used);

        // A user turn completing inside the gate window re-enters the hook; the
        // fresh marker suppresses a SECOND concurrent gate command.
        assert_eq!(
            store
                .try_claim_continuation("s", None, 1_500, true, None)
                .unwrap(),
            ContinuationDecision::Idle
        );

        // Past the gate grace the gate task is presumed dead → re-arbitrate.
        assert!(matches!(
            store
                .try_claim_continuation("s", None, 1_000 + GATE_STALE_GRACE_MS + 1, true, None)
                .unwrap(),
            ContinuationDecision::AwaitingGate(_)
        ));
    }

    #[test]
    fn gate_verdicts_are_discarded_when_the_goal_changed_under_the_gate() {
        let (store, _d) = temp_store();
        let gated = pursuing("s", 5).with_status(GoalStatus::Complete, 1);
        store.put_without_origin(&gated).unwrap();

        // The gate is a shell command: while it runs (tens of seconds, run slot
        // free) the user replaces the objective.
        let replacement = Goal::new("s", "something else entirely", 0, 5);
        store.put_without_origin(&replacement).unwrap();

        let confirmed = gated.clone().with_gate_outcome(GateOutcome::Passed, 9);
        assert!(
            !store.commit_gate_pass(&gated, &confirmed).unwrap(),
            "a stale gate pass must not overwrite the user's new goal"
        );
        assert!(
            store
                .claim_after_gate_veto(&gated, &gated, 9, None)
                .unwrap()
                .is_none(),
            "a stale gate veto must not resurrect the old goal or spawn a run"
        );
        assert_eq!(store.get("s").unwrap().unwrap(), replacement);
    }

    #[test]
    fn gate_pass_commits_when_the_goal_is_untouched() {
        let (store, _d) = temp_store();
        let gated = pursuing("s", 5).with_status(GoalStatus::Complete, 1);
        store.put_without_origin(&gated).unwrap();
        let confirmed = gated.clone().with_gate_outcome(GateOutcome::Passed, 9);
        assert!(store.commit_gate_pass(&gated, &confirmed).unwrap());
        assert_eq!(
            store.get("s").unwrap().unwrap().gate_outcome,
            GateOutcome::Passed
        );
    }

    #[test]
    fn commit_field_update_keeps_the_live_pending_marker() {
        let (store, _d) = temp_store();
        store.put_without_origin(&pursuing("s", 5)).unwrap();
        // The tool reads a snapshot…
        let snapshot = store.get("s").unwrap().unwrap();
        assert_eq!(snapshot.pending_continuation_ms, None);
        // …a continuation is claimed in the gap…
        let ContinuationDecision::Fire { wake_ms, .. } = store
            .try_claim_continuation("s", None, 1_000, false, None)
            .unwrap()
        else {
            panic!("expected Fire");
        };
        // …and the tool writes its (stale) snapshot back.
        let snap_status = snapshot.status;
        let edited = snapshot.with_note(Some("user note".into()), 2_000);
        assert_eq!(
            store.commit_field_update(&edited, snap_status).unwrap(),
            FieldUpdate::Committed
        );
        let live = store.get("s").unwrap().unwrap();
        assert_eq!(live.note.as_deref(), Some("user note"), "the edit landed");
        assert_eq!(
            live.pending_continuation_ms,
            Some(wake_ms),
            "the live claim must survive a tool write"
        );
        assert_eq!(live.continuations_used, 1, "…and so must its accounting");
    }

    #[test]
    fn commit_field_update_reports_a_goal_cleared_under_it() {
        let (store, _d) = temp_store();
        let g = pursuing("s", 5);
        store.put_without_origin(&g).unwrap();
        store.delete("s").unwrap();
        assert_eq!(
            store.commit_field_update(&g, g.status).unwrap(),
            FieldUpdate::Gone
        );
        assert!(
            store.get("s").unwrap().is_none(),
            "a cleared goal must not be re-created by a losing update"
        );
    }

    #[test]
    fn commit_field_update_status_cas_keeps_a_concurrent_block() {
        let (store, _d) = temp_store();
        store.put_without_origin(&pursuing("s", 5)).unwrap();
        // Tool snapshots an Active goal…
        let snapshot = store.get("s").unwrap().unwrap();
        // …a continuation failure blocks it in the read→write gap…
        assert!(store.block_if_active("s", "boom", 500).unwrap());
        // …and the tool commits its stale (still-Active) snapshot with a lesson.
        let edited = snapshot
            .clone()
            .with_lesson_appended("lesson".into(), 1_000);
        assert_eq!(
            store.commit_field_update(&edited, snapshot.status).unwrap(),
            FieldUpdate::StatusSuperseded(GoalStatus::Blocked)
        );
        let live = store.get("s").unwrap().unwrap();
        assert_eq!(
            live.status,
            GoalStatus::Blocked,
            "the concurrent block must not be overwritten by a stale snapshot"
        );
        assert_eq!(live.note.as_deref(), Some("boom"));
        assert!(
            live.lessons.iter().any(|l| l == "lesson"),
            "non-lifecycle fields still commit"
        );
    }

    #[test]
    fn commit_field_update_applies_a_status_change_when_the_cas_holds() {
        let (store, _d) = temp_store();
        store.put_without_origin(&pursuing("s", 5)).unwrap();
        let snapshot = store.get("s").unwrap().unwrap();
        let paused = snapshot.with_status(GoalStatus::Paused, 500);
        assert_eq!(
            store
                .commit_field_update(&paused, GoalStatus::Active)
                .unwrap(),
            FieldUpdate::Committed
        );
        assert_eq!(store.get("s").unwrap().unwrap().status, GoalStatus::Paused);
    }

    #[test]
    fn block_if_abandonable_exempts_parked_goals_of_both_barrier_kinds() {
        let (store, _d) = temp_store();
        // A deadline-timer-parked pursuit recovers via GoalWakeService, not the
        // abandoned run — blocking it would strand the barrier forever.
        store
            .put_without_origin(&pursuing("sess-timer", 5).with_wait_until(9_999, None, 1))
            .unwrap();
        assert!(!store
            .block_if_abandonable("sess-timer", "abandoned", 100)
            .unwrap());
        assert_eq!(
            store.get("sess-timer").unwrap().unwrap().status,
            GoalStatus::Active
        );
        // Same for a task-barrier-parked pursuit.
        store
            .put_without_origin(&pursuing("sess-task", 5).with_wait_on_task("t".into(), None, 1))
            .unwrap();
        assert!(!store
            .block_if_abandonable("sess-task", "abandoned", 100)
            .unwrap());
        assert_eq!(
            store.get("sess-task").unwrap().unwrap().status,
            GoalStatus::Active
        );
        // An unparked active pursuit IS abandonable — its recovery hung on the
        // crashed run.
        store.put_without_origin(&pursuing("sess-live", 5)).unwrap();
        assert!(store
            .block_if_abandonable("sess-live", "abandoned", 100)
            .unwrap());
        assert_eq!(
            store.get("sess-live").unwrap().unwrap().status,
            GoalStatus::Blocked
        );
        // A passive goal is never abandonable (its recovery is the user).
        store
            .put_without_origin(&Goal::new("sess-passive", "obj", 0, 1))
            .unwrap();
        assert!(!store
            .block_if_abandonable("sess-passive", "abandoned", 100)
            .unwrap());
    }

    #[test]
    fn block_and_pause_drop_the_wait_barrier() {
        let (store, _d) = temp_store();
        store
            .put_without_origin(&pursuing("s-block", 5).with_wait_until(9_999, None, 1))
            .unwrap();
        assert!(store.block_if_active("s-block", "boom", 100).unwrap());
        assert!(
            !store.get("s-block").unwrap().unwrap().has_wait_barrier(),
            "a blocked goal is no longer waiting on anything"
        );
        store
            .put_without_origin(&pursuing("s-pause", 5).with_wait_on_task("t".into(), None, 1))
            .unwrap();
        assert!(store.pause_if_active("s-pause", "hold", 100).unwrap());
        let paused = store.get("s-pause").unwrap().unwrap();
        assert!(!paused.has_wait_barrier());
        assert_eq!(paused.status, GoalStatus::Paused);
    }

    #[test]
    fn claim_records_workspace_and_tool_updates_preserve_it() {
        let (store, _d) = temp_store();
        store.put_without_origin(&pursuing("s", 5)).unwrap();
        // A post-run claim records the originating run's project root.
        let d = store
            .try_claim_continuation("s", None, 1_000, false, Some("/proj/x"))
            .unwrap();
        assert!(matches!(d, ContinuationDecision::Fire { .. }));
        assert_eq!(
            store.get("s").unwrap().unwrap().workspace.as_deref(),
            Some("/proj/x")
        );
        // A wake-service re-claim (no workspace info) must NOT wipe it.
        let live = store.get("s").unwrap().unwrap();
        assert_eq!(
            store
                .confirm_fire(
                    "s",
                    live.pending_continuation_ms.unwrap(),
                    live.pending_continuation_ms.unwrap()
                )
                .unwrap(),
            FireDecision::Proceed
        );
        let d = store
            .try_claim_continuation("s", None, 2_000, false, None)
            .unwrap();
        assert!(matches!(d, ContinuationDecision::Fire { .. }));
        assert_eq!(
            store.get("s").unwrap().unwrap().workspace.as_deref(),
            Some("/proj/x"),
            "hook-less claims keep the recorded workspace"
        );
        // …nor may a tool field update roll it back.
        let snapshot = store.get("s").unwrap().unwrap();
        let edited = snapshot.with_note(Some("n".into()), 3_000);
        assert_eq!(
            store
                .commit_field_update(&edited, GoalStatus::Active)
                .unwrap(),
            FieldUpdate::Committed
        );
        assert_eq!(
            store.get("s").unwrap().unwrap().workspace.as_deref(),
            Some("/proj/x")
        );
    }

    // ----- telecom origin (creator provenance) -------------------------

    fn public_ctx(binding: &str) -> crate::gateway::telecom::TelecomPublicContext {
        crate::gateway::telecom::run_origin::sample_public_context(binding)
    }

    fn origin_rows(store: &GoalStore) -> i64 {
        store
            .lock()
            .query_row("SELECT COUNT(*) FROM goal_telecom_origin", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn public_origin_is_stored_and_survives_field_updates_and_atomic_helpers() {
        use crate::gateway::telecom::MarkerRestore;
        let (store, _d) = temp_store();
        let ctx = public_ctx("b-1");
        let g = pursuing("s-pub", 5);
        store.put_with_origin(&g, Some(&ctx)).unwrap();
        assert_eq!(
            store
                .origin_for(&store.get("s-pub").unwrap().unwrap())
                .unwrap(),
            MarkerRestore::Public(ctx.clone())
        );

        // A tool-side field update goes through `commit_field_update`, which
        // never receives an origin and must not drop or rewrite it.
        let snap = store.get("s-pub").unwrap().unwrap();
        let edited = snap.with_note(Some("n".into()), 3_000);
        store
            .commit_field_update(&edited, GoalStatus::Active)
            .unwrap();
        // A plain `put` (state-machine writers) must not touch it either.
        let again = store.get("s-pub").unwrap().unwrap();
        store.put_without_origin(&again).unwrap();
        assert_eq!(
            store
                .origin_for(&store.get("s-pub").unwrap().unwrap())
                .unwrap(),
            MarkerRestore::Public(ctx)
        );
        assert_eq!(origin_rows(&store), 1);
    }

    #[test]
    fn ordinary_origin_restores_as_ordinary_and_a_missing_row_is_legacy() {
        use crate::gateway::telecom::MarkerRestore;
        let (store, _d) = temp_store();
        let g = pursuing("s-ord", 5);
        store.put_with_origin(&g, None).unwrap();
        assert_eq!(store.origin_for(&g).unwrap(), MarkerRestore::Ordinary);

        // A goal written by a pre-origin build (plain `put`, no row).
        let old = pursuing("s-old", 5);
        store.put_without_origin(&old).unwrap();
        assert_eq!(
            store.origin_for(&old).unwrap(),
            MarkerRestore::LegacyUnproven
        );
    }

    #[test]
    fn a_new_objective_under_none_replaces_the_old_public_origin() {
        use crate::gateway::telecom::MarkerRestore;
        let (store, _d) = temp_store();
        let first = pursuing("s-swap", 5);
        store
            .put_with_origin(&first, Some(&public_ctx("b-1")))
            .unwrap();
        // Same session, different objective => different goal id.
        let second = Goal::new("s-swap", "a different objective", 0, 2_000);
        assert_ne!(first.id, second.id);
        store.put_with_origin(&second, None).unwrap();
        let live = store.get("s-swap").unwrap().unwrap();
        assert_eq!(live.id, second.id);
        assert_eq!(store.origin_for(&live).unwrap(), MarkerRestore::Ordinary);
        assert_eq!(origin_rows(&store), 1, "replaced, not accumulated");
    }

    #[test]
    fn a_new_objective_under_a_different_public_context_replaces_it() {
        use crate::gateway::telecom::MarkerRestore;
        let (store, _d) = temp_store();
        let first = pursuing("s-swap2", 5);
        store
            .put_with_origin(&first, Some(&public_ctx("b-1")))
            .unwrap();
        let second = Goal::new("s-swap2", "other", 0, 2_000);
        let other = public_ctx("b-2");
        store.put_with_origin(&second, Some(&other)).unwrap();
        assert_eq!(
            store.origin_for(&second).unwrap(),
            MarkerRestore::Public(other)
        );
    }

    /// The awaited gap between a caller's pre-read and its claim: the user
    /// re-sets the SAME objective (same deterministic goal id) under another
    /// origin. The claim must hand back the LIVE goal's origin, never the
    /// pre-read one, in both directions.
    #[test]
    fn bound_claim_returns_the_live_goals_origin_after_a_same_id_replacement() {
        let (store, _d) = temp_store();
        let ctx = public_ctx("b-live");

        // public (pre-read) -> ordinary (live)
        let pre_public = pursuing("s-b1", 5);
        store.put_with_origin(&pre_public, Some(&ctx)).unwrap();
        store.put_with_origin(&pre_public, None).unwrap();
        let claimed = store
            .try_claim_continuation_bound(&pre_public, None, 1_000, false, None)
            .unwrap();
        assert!(
            matches!(
                claimed,
                BoundClaim::Claimed {
                    origin: None,
                    decision: ContinuationDecision::Fire { .. }
                }
            ),
            "the live (ordinary) origin must win over the pre-read public one: {claimed:?}"
        );

        // ordinary (pre-read) -> public (live)
        let pre_ordinary = pursuing("s-b2", 5);
        store.put_with_origin(&pre_ordinary, None).unwrap();
        store.put_with_origin(&pre_ordinary, Some(&ctx)).unwrap();
        match store
            .try_claim_continuation_bound(&pre_ordinary, None, 1_000, false, None)
            .unwrap()
        {
            BoundClaim::Claimed {
                origin: Some(got),
                decision: ContinuationDecision::Fire { .. },
            } => assert!(got == ctx, "the live public origin must be returned"),
            other => panic!("expected a public Claimed Fire, got {other:?}"),
        }
    }

    #[test]
    fn bound_claim_drops_a_replaced_or_cleared_goal_without_writing() {
        let (store, _d) = temp_store();
        let pre = pursuing("s-b3", 5);
        store.put_with_origin(&pre, None).unwrap();

        // Different objective (different id) under a public origin.
        let other = Goal::new("s-b3", "something else", 0, 5)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 });
        store
            .put_with_origin(&other, Some(&public_ctx("b-new")))
            .unwrap();
        assert_eq!(
            store
                .try_claim_continuation_bound(&pre, None, 1_000, false, None)
                .unwrap(),
            BoundClaim::Replaced
        );
        let live = store.get("s-b3").unwrap().unwrap();
        assert_eq!(live.continuations_used, 0, "no iteration spent");
        assert!(live.pending_continuation_ms.is_none(), "no marker stamped");

        // Same id, different creator identity.
        let by_other = pre.clone().with_author(Some("u-someone-else".into()));
        store.put_with_origin(&by_other, None).unwrap();
        assert_eq!(
            store
                .try_claim_continuation_bound(&pre, None, 1_000, false, None)
                .unwrap(),
            BoundClaim::Replaced
        );

        // Cleared.
        store.delete("s-b3").unwrap();
        assert_eq!(
            store
                .try_claim_continuation_bound(&pre, None, 1_000, false, None)
                .unwrap(),
            BoundClaim::Replaced
        );
    }

    #[test]
    fn bound_claim_refuses_an_untrustworthy_origin_without_writing() {
        let (store, _d) = temp_store();
        let g = pursuing("s-b4", 5);
        store.put_with_origin(&g, Some(&public_ctx("b-1"))).unwrap();
        store.corrupt_origin_marker_for_test("s-b4");
        assert!(matches!(
            store
                .try_claim_continuation_bound(&g, None, 1_000, false, None)
                .unwrap(),
            BoundClaim::Refused(_)
        ));
        let live = store.get("s-b4").unwrap().unwrap();
        assert_eq!(live.continuations_used, 0);
        assert!(live.pending_continuation_ms.is_none());
    }

    /// A busy re-arm carries the claimed step's origin across a sleep. A goal
    /// replaced meanwhile under a DIFFERENT origin must be dropped, not re-run
    /// with the stale captured one; a same-origin replacement is origin-safe.
    #[test]
    fn rearm_after_busy_only_retries_while_the_live_origin_equals_the_captured_one() {
        let ctx = public_ctx("b-rearm");
        for (live_origin, captured, expect_retry) in [
            (Some(ctx.clone()), Some(ctx.clone()), true),
            (None, None, true),
            (None, Some(ctx.clone()), false), // public -> ordinary
            (Some(ctx.clone()), None, false), // ordinary -> public
        ] {
            let (store, _d) = temp_store();
            let g = pursuing("s-r", 5);
            store.put_with_origin(&g, captured.as_ref()).unwrap();
            let ContinuationDecision::Fire { wake_ms, .. } = store
                .try_claim_continuation("s-r", None, 1_000, false, None)
                .unwrap()
            else {
                panic!("expected Fire");
            };
            store.confirm_fire("s-r", wake_ms, wake_ms).unwrap();
            // The replacement lands while the run is busy-colliding.
            store.put_with_origin(&g, live_origin.as_ref()).unwrap();
            let decision = store
                .rearm_after_busy("s-r", 2_000, captured.as_ref())
                .unwrap();
            assert_eq!(
                matches!(decision, RearmDecision::Retry { .. }),
                expect_retry,
                "live={live_origin:?} captured={captured:?} -> {decision:?}"
            );
        }
    }

    /// A run about to execute must be for the goal whose origin it carries,
    /// even when the replacement kept the pending marker (field-preserving
    /// writers keep it) - the marker equality alone would let it through.
    #[test]
    fn confirm_fire_for_origin_supersedes_a_run_whose_origin_no_longer_matches() {
        let ctx = public_ctx("b-fire");
        for (live_origin, captured, expect_proceed) in [
            (Some(ctx.clone()), Some(ctx.clone()), true),
            (None, None, true),
            (None, Some(ctx.clone()), false),
            (Some(ctx.clone()), None, false),
        ] {
            let (store, _d) = temp_store();
            let g = pursuing("s-f", 5);
            store.put_with_origin(&g, captured.as_ref()).unwrap();
            let ContinuationDecision::Fire { wake_ms, .. } = store
                .try_claim_continuation("s-f", None, 1_000, false, None)
                .unwrap()
            else {
                panic!("expected Fire");
            };
            // Replacement that KEEPS the claimed marker, under another origin.
            let claimed = store.get("s-f").unwrap().unwrap();
            store
                .put_with_origin(&claimed, live_origin.as_ref())
                .unwrap();
            let decision = store
                .confirm_fire_for_origin("s-f", wake_ms, wake_ms, captured.as_ref())
                .unwrap();
            assert_eq!(
                decision == FireDecision::Proceed,
                expect_proceed,
                "live={live_origin:?} captured={captured:?} -> {decision:?}"
            );
            if !expect_proceed {
                assert_eq!(
                    store.get("s-f").unwrap().unwrap().pending_continuation_ms,
                    Some(wake_ms),
                    "a superseded run must not consume the marker"
                );
            }
        }
    }

    #[test]
    fn gate_veto_claim_requires_the_live_origin_to_equal_the_resolved_one() {
        let ctx = public_ctx("b-gate");
        let gated = pursuing("s-g", 5).with_status(GoalStatus::Complete, 1);
        for (live_origin, resolved, expect_claim) in [
            (Some(ctx.clone()), Some(ctx.clone()), true),
            (None, Some(ctx.clone()), false),
            (Some(ctx.clone()), None, false),
        ] {
            let (store, _d) = temp_store();
            store.put_with_origin(&gated, resolved.as_ref()).unwrap();
            store.put_with_origin(&gated, live_origin.as_ref()).unwrap();
            let claimed = store
                .claim_after_gate_veto(&gated, &gated, 9, resolved.as_ref())
                .unwrap();
            assert_eq!(claimed.is_some(), expect_claim, "live={live_origin:?}");
        }
    }

    #[test]
    fn delete_removes_the_origin_row_in_the_same_step() {
        use crate::gateway::telecom::MarkerRestore;
        let (store, _d) = temp_store();
        let g = pursuing("s-del", 5);
        store.put_with_origin(&g, Some(&public_ctx("b-1"))).unwrap();
        assert_eq!(origin_rows(&store), 1);
        store.delete("s-del").unwrap();
        assert_eq!(origin_rows(&store), 0);
        // Re-created through a bare `put` must not resurrect the old origin.
        store.put_without_origin(&g).unwrap();
        assert_eq!(store.origin_for(&g).unwrap(), MarkerRestore::LegacyUnproven);
    }

    #[test]
    fn an_origin_row_for_a_different_goal_id_fails_closed() {
        use crate::gateway::telecom::MarkerRestore;
        let (store, _d) = temp_store();
        let first = pursuing("s-mis", 5);
        store
            .put_with_origin(&first, Some(&public_ctx("b-1")))
            .unwrap();
        // A writer that swapped the goal row without touching the origin row
        // (plain `put` of a different objective) leaves a stale origin: the
        // new goal must not inherit it, and must not be treated as ordinary.
        let swapped = Goal::new("s-mis", "swapped via plain put", 0, 3_000);
        store.put_without_origin(&swapped).unwrap();
        assert!(matches!(
            store.origin_for(&swapped).unwrap(),
            MarkerRestore::Refuse(_)
        ));
    }

    #[test]
    fn a_corrupt_or_unknown_origin_marker_fails_closed() {
        use crate::gateway::telecom::MarkerRestore;
        let (store, _d) = temp_store();
        let g = pursuing("s-bad", 5);
        store.put_with_origin(&g, None).unwrap();
        for bad in ["not json", r#"{"version":99,"state":"public"}"#] {
            store
                .lock()
                .execute(
                    "UPDATE goal_telecom_origin SET marker = ?1 WHERE session_id = 's-bad'",
                    rusqlite::params![bad],
                )
                .unwrap();
            assert!(
                matches!(store.origin_for(&g).unwrap(), MarkerRestore::Refuse(_)),
                "{bad}"
            );
        }
    }

    #[test]
    fn goal_json_and_schema_carry_no_telecom_fields() {
        let (store, _d) = temp_store();
        let g = pursuing("s-json", 5);
        store
            .put_with_origin(&g, Some(&public_ctx("b-secret")))
            .unwrap();
        let raw: String = store
            .lock()
            .query_row(
                "SELECT json FROM goals WHERE session_id='s-json'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        for needle in ["b-secret", "binding", "region", "telecom", "origin"] {
            assert!(!raw.contains(needle), "goal row leaked {needle}: {raw}");
        }
        let schema = serde_json::to_string(&schemars::schema_for!(Goal)).unwrap();
        for needle in ["binding", "region", "telecom"] {
            assert!(!schema.contains(needle), "Goal schema leaked {needle}");
        }
    }

    #[test]
    fn commit_field_update_never_clobbers_the_author() {
        let (store, _d) = temp_store();
        let owned = pursuing("s-author", 5).with_author(Some("u-bob".into()));
        store.put_without_origin(&owned).unwrap();
        let snapshot = store.get("s-author").unwrap().unwrap();
        // A tool snapshot rebuilt without the author must not erase it.
        let edited = snapshot
            .with_author(None)
            .with_note(Some("n".into()), 3_000);
        store
            .commit_field_update(&edited, GoalStatus::Active)
            .unwrap();
        let after = store.get("s-author").unwrap().unwrap();
        assert_eq!(after.author_user_id.as_deref(), Some("u-bob"));
    }

    #[test]
    fn commit_field_update_never_clobbers_owner_scope() {
        // Mirrors `claim_records_workspace_and_tool_updates_preserve_it`: a
        // tool-side field update (computed from a `get` snapshot) must not
        // roll back the owner/scope attribution stamped at creation.
        let (store, _d) = temp_store();
        let attr = crate::scope::ScopeAttribution::personal("u-alice");
        let owned = pursuing("s", 5).with_owner_scope(Some(&attr));
        store.put_without_origin(&owned).unwrap();

        let snapshot = store.get("s").unwrap().unwrap();
        assert_eq!(snapshot.owner_user_id.as_deref(), Some("u-alice"));
        // Simulate a tool call that read a stale/bare snapshot (e.g. one built
        // fresh via Goal::new without re-stamping owner_scope) and wrote it back.
        let edited = snapshot.with_note(Some("n".into()), 3_000);
        assert_eq!(
            store
                .commit_field_update(&edited, GoalStatus::Active)
                .unwrap(),
            FieldUpdate::Committed
        );
        let after = store.get("s").unwrap().unwrap();
        assert_eq!(after.owner_user_id.as_deref(), Some("u-alice"));
        assert_eq!(after.scope_id.as_deref(), Some("personal:u-alice"));
        assert_eq!(
            after.note.as_deref(),
            Some("n"),
            "the actual edit still lands"
        );
    }

    #[test]
    fn pause_all_owned_by_pauses_exactly_that_users_active_goals() {
        let (store, _d) = temp_store();
        let alice = crate::scope::ScopeAttribution::personal("u-alice");
        let bob = crate::scope::ScopeAttribution::personal("u-bob");
        store
            .put_without_origin(&pursuing("s-alice-1", 5).with_owner_scope(Some(&alice)))
            .unwrap();
        store
            .put_without_origin(&pursuing("s-alice-2", 5).with_owner_scope(Some(&alice)))
            .unwrap();
        store
            .put_without_origin(&pursuing("s-bob", 5).with_owner_scope(Some(&bob)))
            .unwrap();
        // A legacy (pre-P1) row: owner_user_id is None, never alice's.
        store.put_without_origin(&pursuing("s-legacy", 5)).unwrap();

        let count = store.pause_all_owned_by("u-alice").unwrap();
        assert_eq!(count, 2, "only alice's two active goals are paused");

        assert_eq!(
            store.get("s-alice-1").unwrap().unwrap().status,
            GoalStatus::Paused
        );
        assert_eq!(
            store.get("s-alice-2").unwrap().unwrap().status,
            GoalStatus::Paused
        );
        assert_eq!(
            store.get("s-bob").unwrap().unwrap().status,
            GoalStatus::Active,
            "bob's goal must be untouched"
        );
        assert_eq!(
            store.get("s-legacy").unwrap().unwrap().status,
            GoalStatus::Active,
            "legacy None-owner rows belong to the platform owner, not alice — untouched"
        );
    }

    /// The deliberate asymmetry, pinned with two explicit numbers rather than
    /// with an equality: a goal alice owns but has already PAUSED is one the
    /// freeze reports as 0-changed and the dossier still counts as hers. A
    /// counter that reused the freeze's `is_active()` filter would report 1
    /// here instead of 2, and the operator would deactivate her believing the
    /// paused goal was somebody else's.
    #[test]
    fn count_owned_by_counts_what_she_owns_not_what_a_freeze_would_change() {
        let (store, _d) = temp_store();
        let alice = crate::scope::ScopeAttribution::personal("u-alice");
        let bob = crate::scope::ScopeAttribution::personal("u-bob");
        store
            .put_without_origin(&pursuing("s-alice-active", 5).with_owner_scope(Some(&alice)))
            .unwrap();
        store
            .put_without_origin(
                &pursuing("s-alice-paused", 5)
                    .with_owner_scope(Some(&alice))
                    .with_status(GoalStatus::Paused, 1),
            )
            .unwrap();
        store
            .put_without_origin(&pursuing("s-bob", 5).with_owner_scope(Some(&bob)))
            .unwrap();
        // Legacy (pre-P1) row: owned by nobody, so counted for nobody.
        store.put_without_origin(&pursuing("s-legacy", 5)).unwrap();

        assert_eq!(
            store.count_owned_by("u-alice").unwrap(),
            2,
            "the read counts what she OWNS, paused goal included"
        );
        assert_eq!(
            store.pause_all_owned_by("u-alice").unwrap(),
            1,
            "the freeze reports only what it CHANGED — the already-paused goal is 0-changed"
        );
        assert_eq!(
            store.count_owned_by("u-legacy-nobody").unwrap(),
            0,
            "an unstamped row appears in no principal's dossier"
        );
    }

    #[test]
    fn pause_all_owned_by_is_a_no_op_for_a_user_with_no_active_goals() {
        let (store, _d) = temp_store();
        let bob = crate::scope::ScopeAttribution::personal("u-bob");
        store
            .put_without_origin(&pursuing("s-bob", 5).with_owner_scope(Some(&bob)))
            .unwrap();
        assert_eq!(store.pause_all_owned_by("u-alice").unwrap(), 0);
        assert_eq!(
            store.get("s-bob").unwrap().unwrap().status,
            GoalStatus::Active
        );
    }

    #[test]
    fn block_if_active_never_clobbers_a_terminal_goal() {
        let (store, _d) = temp_store();
        let done = pursuing("s", 5).with_status(GoalStatus::Complete, 1);
        store.put_without_origin(&done).unwrap();
        assert!(!store.block_if_active("s", "boom", 9).unwrap());
        assert_eq!(
            store.get("s").unwrap().unwrap().status,
            GoalStatus::Complete
        );

        store.put_without_origin(&pursuing("s", 5)).unwrap();
        assert!(store.block_if_active("s", "boom", 9).unwrap());
        let g = store.get("s").unwrap().unwrap();
        assert_eq!(g.status, GoalStatus::Blocked);
        assert_eq!(g.note.as_deref(), Some("boom"));
    }

    #[test]
    fn block_if_not_terminal_retires_a_paused_goal_but_not_a_finished_one() {
        let (store, _d) = temp_store();

        // Paused: the session is being retired, so a Paused goal here can never
        // be resumed again (arming is refused cross-session and this session is
        // about to become unreachable). Retire it honestly.
        let paused = Goal::new("sess-p", "obj", 0, 1_000).with_status(GoalStatus::Paused, 1_000);
        store.put_without_origin(&paused).unwrap();
        assert!(store
            .block_if_not_terminal("sess-p", "closed", 2_000)
            .unwrap());
        let live = store.get("sess-p").unwrap().unwrap();
        assert_eq!(live.status, GoalStatus::Blocked);
        assert_eq!(live.note.as_deref(), Some("closed"));

        // Active: same as `block_if_active`.
        let active = Goal::new("sess-a", "obj", 0, 1_000);
        store.put_without_origin(&active).unwrap();
        assert!(store
            .block_if_not_terminal("sess-a", "closed", 2_000)
            .unwrap());
        assert_eq!(
            store.get("sess-a").unwrap().unwrap().status,
            GoalStatus::Blocked
        );

        // Terminal states keep their own verdict and their own note.
        for status in [GoalStatus::Complete, GoalStatus::Blocked] {
            let g = Goal::new("sess-t", "obj", 0, 1_000)
                .with_status(status, 1_000)
                .with_note(Some("original".into()), 1_000);
            store.put_without_origin(&g).unwrap();
            assert!(!store
                .block_if_not_terminal("sess-t", "closed", 2_000)
                .unwrap());
            let live = store.get("sess-t").unwrap().unwrap();
            assert_eq!(live.status, status);
            assert_eq!(live.note.as_deref(), Some("original"));
        }
    }

    /// Regression (W1): the gate-less Idle arm re-observes the same terminal
    /// `Complete` row on every later turn — the settle-notify claim must fire
    /// exactly once per completion WRITE, not once per observation, and must
    /// fire again for a genuinely new completion (re-set or re-completed goal).
    #[test]
    fn settle_notify_fires_once_per_completion_write() {
        let (store, _d) = temp_store();
        let done = pursuing("s", 5).with_status(GoalStatus::Complete, 1_000);

        assert!(store.try_claim_settle_notify(&done).unwrap());
        assert!(
            !store.try_claim_settle_notify(&done).unwrap(),
            "re-observing the same completion write must stay silent"
        );

        // Resume → re-complete: a new completion write (new updated_at_ms)
        // is a genuinely new victory claim.
        let redone = done
            .clone()
            .with_status(GoalStatus::Active, 2_000)
            .with_status(GoalStatus::Complete, 3_000);
        assert!(store.try_claim_settle_notify(&redone).unwrap());
        assert!(!store.try_claim_settle_notify(&redone).unwrap());

        // A different session's goal is independent.
        let other = pursuing("s2", 5).with_status(GoalStatus::Complete, 1_000);
        assert!(store.try_claim_settle_notify(&other).unwrap());
    }

    /// A claim spent on a poke that did not happen must be recoverable.
    ///
    /// The claim is one-shot and a still-`Complete` goal's stamp never moves
    /// again, so without a release the victory review is retired **forever**
    /// for that completion — no cron handle at boot, or a `run_job` that
    /// refused, and the paired watcher simply never looked. Release is scoped
    /// to our own stamp so a newer completion's claim is never erased.
    #[test]
    fn releasing_an_unpoked_settle_claim_allows_exactly_one_retry() {
        let (store, _d) = temp_store();
        let done = pursuing("s", 5).with_status(GoalStatus::Complete, 1_000);

        assert!(store.try_claim_settle_notify(&done).unwrap());
        assert!(!store.try_claim_settle_notify(&done).unwrap());

        assert!(store.release_settle_notify(&done).unwrap());
        assert!(
            store.try_claim_settle_notify(&done).unwrap(),
            "the same completion must be claimable again after a released claim"
        );
        assert!(!store.try_claim_settle_notify(&done).unwrap());

        // Releasing a stamp we no longer hold is a no-op: a newer completion
        // has already taken the row and must keep its claim.
        let redone = done
            .clone()
            .with_status(GoalStatus::Active, 2_000)
            .with_status(GoalStatus::Complete, 3_000);
        assert!(store.try_claim_settle_notify(&redone).unwrap());
        assert!(
            !store.release_settle_notify(&done).unwrap(),
            "an older stamp must not release the newer completion's claim"
        );
        assert!(!store.try_claim_settle_notify(&redone).unwrap());
    }

    /// Regression (W1 review): a post-completion field edit (lesson/note
    /// append) bumps `updated_at_ms` but is NOT a new victory claim — the
    /// stamp keys on `completed_at_ms`, so the edited row must stay silent.
    #[test]
    fn settle_notify_ignores_post_completion_field_edits() {
        let (store, _d) = temp_store();
        let done = pursuing("s", 5).with_status(GoalStatus::Complete, 1_000);
        assert!(store.try_claim_settle_notify(&done).unwrap());

        let annotated = done
            .clone()
            .with_lesson_appended("lesson X".into(), 2_000)
            .with_note(Some("post-mortem".into()), 3_000);
        assert_eq!(annotated.completed_at_ms, Some(1_000));
        assert!(
            !store.try_claim_settle_notify(&annotated).unwrap(),
            "lesson/note edits on a still-Complete goal must not re-fire"
        );

        // Leaving Complete clears the stamp; a genuine re-completion mints a
        // fresh one and fires again.
        let reopened = annotated.with_status(GoalStatus::Active, 4_000);
        assert_eq!(reopened.completed_at_ms, None);
        let redone = reopened.with_status(GoalStatus::Complete, 5_000);
        assert_eq!(redone.completed_at_ms, Some(5_000));
        assert!(store.try_claim_settle_notify(&redone).unwrap());
    }

    /// Regression (legacy Complete rows): a goal persisted before
    /// `completed_at_ms` was added carries `status=Complete` with
    /// `completed_at_ms=None`. The old `settle_stamp` fell back to
    /// `updated_at_ms`, so any tool-side edit (lesson/note) re-minted a
    /// fresh stamp and false-fired the watcher for an already-settled
    /// completion. The new `settle_stamp` arms a stable per-goal key for
    /// this shape — so a legacy Complete goal fires settle-notify at most
    /// once and stays silent on every subsequent field edit.
    #[test]
    fn legacy_complete_goal_does_not_refire_on_post_completion_field_edits() {
        let (store, _d) = temp_store();
        // Build a Complete goal as if it had been serialized before the
        // `completed_at_ms` field landed: status=Complete, completed_at_ms=None.
        let complete = pursuing("legacy-s", 5).with_status(GoalStatus::Complete, 1_000);
        let complete_json = serde_json::to_string(&complete).unwrap();
        // `with_status` always sets `completed_at_ms` for the (false,true)
        // arm — reach the legacy shape by stripping the field via
        // `serde_json::Value` and re-parsing, mirroring a real upgrade row
        // that pre-dates the field.
        let mut v: serde_json::Value = serde_json::from_str(&complete_json).unwrap();
        v.as_object_mut().unwrap().remove("completed_at_ms");
        let legacy: Goal = serde_json::from_value(v).unwrap();
        assert!(legacy.completed_at_ms.is_none());
        assert_eq!(legacy.status, GoalStatus::Complete);

        store.put_without_origin(&legacy).unwrap();
        assert!(
            store.try_claim_settle_notify(&legacy).unwrap(),
            "the first claim on a legacy Complete row still fires"
        );
        assert!(
            !store.try_claim_settle_notify(&legacy).unwrap(),
            "re-observing the same legacy completion must stay silent"
        );

        // A tool-side edit (lesson/note) bumps `updated_at_ms` but must NOT
        // mint a new stamp — that is exactly the false-fire the old fallback
        // allowed.
        let edited = legacy
            .clone()
            .with_lesson_appended("lesson X".into(), 2_000)
            .with_note(Some("post-mortem".into()), 3_000);
        store.put_without_origin(&edited).unwrap();
        assert!(
            !store.try_claim_settle_notify(&edited).unwrap(),
            "post-completion field edits on a legacy Complete goal must NOT re-fire"
        );
    }

    #[test]
    fn confirm_fire_refuses_and_arbitrates_a_wake_that_is_now_out_of_bounds() {
        use crate::goal::PursuitMode;
        let (store, _d) = temp_store();
        // A claimed timer whose deadline passed while it slept — the shape a
        // daemon restart produces, where the boot re-arm replays the stored
        // marker directly. `is_active()` + marker match alone would fire it.
        let g = Goal::new("sess-late", "obj", 0, 1_000)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 })
            .with_deadline_ms(Some(50_000))
            .with_wait_until(200_000, None, 1_000)
            .with_pending_continuation(Some(200_000));
        store.put_without_origin(&g).unwrap();

        let FireDecision::OutOfBounds { note } =
            store.confirm_fire("sess-late", 200_000, 200_000).unwrap()
        else {
            panic!("a wake past the deadline must not proceed");
        };
        assert!(note.contains("wall-clock"), "got: {note}");
        let live = store.get("sess-late").unwrap().unwrap();
        assert_eq!(live.status, GoalStatus::Blocked);
        assert_eq!(live.pending_continuation_ms, None);
        assert!(!live.has_wait_barrier());
    }

    #[test]
    fn confirm_fire_arbitrates_a_wake_that_was_in_bounds_but_fires_past_the_deadline() {
        use crate::goal::PursuitMode;
        let (store, _d) = temp_store();
        // Deadline at 30_000; the model parks until 20_000 — comfortably INSIDE
        // the bound, so the claim armed it correctly. The daemon then dies and
        // comes back five hours later. `fires_out_of_bounds(goal, wake, now)` is
        // `wake > deadline`, which is the right question when projecting a
        // future wake and the wrong one now: 20_000 > 30_000 stays false forever,
        // however long the process was gone, so a full LLM turn ran hours past
        // the user's `timeout_minutes`. At fire time the fact that matters is
        // `now > deadline` — what `should_continue` reads, and what this path
        // never consults.
        let g = Goal::new("sess-late-now", "obj", 0, 1_000)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 })
            .with_deadline_ms(Some(30_000))
            .with_wait_until(20_000, None, 1_000)
            .with_pending_continuation(Some(20_000));
        store.put_without_origin(&g).unwrap();

        let FireDecision::OutOfBounds { note } = store
            .confirm_fire("sess-late-now", 20_000, 18_020_000)
            .unwrap()
        else {
            panic!("a wake firing five hours past the deadline must not proceed");
        };
        assert!(note.contains("wall-clock"), "got: {note}");
        let live = store.get("sess-late-now").unwrap().unwrap();
        assert_eq!(live.status, GoalStatus::Blocked);
        assert_eq!(live.pending_continuation_ms, None);
        assert!(!live.has_wait_barrier());

        // And the `max` must not over-block: a wake firing on time, inside a
        // deadline, still proceeds.
        let ok = Goal::new("sess-on-time", "obj", 0, 1_000)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 })
            .with_deadline_ms(Some(30_000))
            .with_wait_until(20_000, None, 1_000)
            .with_pending_continuation(Some(20_000));
        store.put_without_origin(&ok).unwrap();
        assert!(matches!(
            store.confirm_fire("sess-on-time", 20_000, 20_050).unwrap(),
            FireDecision::Proceed
        ));
    }

    #[test]
    fn confirm_fire_still_proceeds_and_still_reports_supersession() {
        use crate::goal::PursuitMode;
        let (store, _d) = temp_store();
        let g = Goal::new("sess-ok", "obj", 0, 1_000)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 })
            .with_pending_continuation(Some(7_000));
        store.put_without_origin(&g).unwrap();
        assert!(matches!(
            store.confirm_fire("sess-ok", 7_000, 7_000).unwrap(),
            FireDecision::Proceed
        ));
        // The marker was consumed, so a second confirm is superseded.
        assert!(matches!(
            store.confirm_fire("sess-ok", 7_000, 7_100).unwrap(),
            FireDecision::Superseded
        ));
        // A goal with no marker at all is likewise superseded, never OutOfBounds.
        assert!(matches!(
            store.confirm_fire("sess-missing", 7_000, 7_100).unwrap(),
            FireDecision::Superseded
        ));
    }

    #[test]
    fn confirm_fire_consumes_the_timer_barrier_it_just_fired() {
        use crate::goal::PursuitMode;
        let (store, _d) = temp_store();
        // The designed park path: `goal(update, wait_minutes=1)` writes the
        // barrier, and the post_run claim arms an exact timer while KEEPING it
        // (the claim's lazy self-clear only drops an ELAPSED barrier, and this
        // one is still in the future).
        let g = Goal::new("sess-fired", "obj", 0, 1_000)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 })
            .with_wait_until(61_000, Some("cooldown".into()), 1_000);
        store.put_without_origin(&g).unwrap();
        let ContinuationDecision::Fire { wake_ms, .. } = store
            .try_claim_continuation("sess-fired", None, 1_000, false, None)
            .unwrap()
        else {
            panic!("a parked timer barrier must claim its wake");
        };
        assert_eq!(
            store.get("sess-fired").unwrap().unwrap().waiting_until_ms,
            Some(61_000),
            "the claim arms the timer and carries the unelapsed barrier into the park"
        );

        assert_eq!(
            store.confirm_fire("sess-fired", wake_ms, 61_000).unwrap(),
            FireDecision::Proceed
        );
        // The fire instant IS the moment the barrier is satisfied. Leaving it on
        // the row hands `GoalWakeService::sweep_once` its exact claim shape —
        // Active + Active pursuit + no task barrier + no pending marker +
        // elapsed timer — for the whole duration of the run this fire just
        // started, so any sweep tick during that run claims a SECOND
        // continuation for a goal that is already running.
        let live = store.get("sess-fired").unwrap().unwrap();
        assert!(
            !live.has_wait_barrier(),
            "a fired timer wake must consume the barrier it fired on"
        );
        assert_eq!(
            live.waiting_reason, None,
            "and the reason that explained the park with it"
        );
        assert_eq!(live.pending_continuation_ms, None);
        assert_eq!(
            live.status,
            GoalStatus::Active,
            "only the barrier is gone — the woken run continues"
        );
    }

    #[test]
    fn confirm_fire_does_not_consume_a_barrier_it_was_not_armed_for() {
        use crate::goal::PursuitMode;
        let (store, _d) = temp_store();
        // A NORMAL continuation fires through this same arm with `wake_ms` = the
        // claim's `now` and no barrier of its own. An unsatisfied barrier on the
        // row therefore belongs to whoever wrote it — `goal(update,
        // wait_for_task=…)` landing in the gap between `commit_field_update` and
        // `supersede_wait_timer` is the one way to get there — and consuming it
        // would silently discard the model's park. Only a SATISFIED timer (this
        // fire's own instant, or one the clock has passed) is this fire's to drop.
        let task_parked = Goal::new("sess-other-barrier", "obj", 0, 1_000)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 })
            .with_wait_on_task("task-9".into(), Some("waiting on the build".into()), 6_900)
            .with_pending_continuation(Some(7_000));
        store.put_without_origin(&task_parked).unwrap();
        assert_eq!(
            store
                .confirm_fire("sess-other-barrier", 7_000, 7_100)
                .unwrap(),
            FireDecision::Proceed
        );
        let live = store.get("sess-other-barrier").unwrap().unwrap();
        assert_eq!(
            live.waiting_on_task.as_deref(),
            Some("task-9"),
            "a task barrier is not satisfied by a timer fire"
        );
        assert_eq!(live.waiting_reason.as_deref(), Some("waiting on the build"));
    }

    #[test]
    fn park_if_active_arms_a_timer_barrier_without_leaving_active() {
        use crate::goal::PursuitMode;
        let (store, _d) = temp_store();
        let g = Goal::new("sess-park", "obj", 0, 1_000)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 })
            .with_pending_continuation(Some(1_000));
        store.put_without_origin(&g).unwrap();

        assert!(store
            .park_if_active("sess-park", 300_000, "RATE_LIMITED: retry later", 2_000)
            .unwrap());
        let live = store.get("sess-park").unwrap().unwrap();
        assert_eq!(live.status, GoalStatus::Active, "a park is not a verdict");
        assert_eq!(live.waiting_until_ms, Some(300_000));
        assert_eq!(
            live.waiting_reason.as_deref(),
            Some("RATE_LIMITED: retry later")
        );
        assert_eq!(
            live.pending_continuation_ms, None,
            "the failed run's marker must not gate the new park's wake"
        );
    }

    #[test]
    fn park_if_active_never_touches_a_terminal_or_paused_goal() {
        let (store, _d) = temp_store();
        for status in [
            GoalStatus::Blocked,
            GoalStatus::Complete,
            GoalStatus::Paused,
        ] {
            let g = Goal::new("sess-t", "obj", 0, 1_000).with_status(status, 1_000);
            store.put_without_origin(&g).unwrap();
            assert!(
                !store
                    .park_if_active("sess-t", 300_000, "why", 2_000)
                    .unwrap(),
                "must not park a {status:?} goal"
            );
            let live = store.get("sess-t").unwrap().unwrap();
            assert_eq!(live.status, status);
            assert!(!live.has_wait_barrier());
        }
        // No goal at all is likewise a no-op, never a resurrection.
        assert!(!store.park_if_active("nope", 300_000, "why", 2_000).unwrap());
    }
}
