//! Crash durability for the busy-input wait lane.
//!
//! The lane registry (`super::lanes`) is process memory: a `HashMap` behind
//! a `OnceLock`, nothing on disk, and a `super::TicketGuard` carries no
//! payload — the full `RunRequest` lives only in the two spawn closures
//! (`super::spawn` for Panel/CLI, `inbound_router::executor` for channels).
//! A daemon that died mid-queue therefore resumed the *interrupted run* (via
//! `ResumeCoordinator`) while every message queued behind it vanished without
//! a trace: the `Rejected`/`TimedOut`/`Purged` receipts are emitted by the
//! waiting task itself, and a dead process emits nothing. Unlike cron /
//! heartbeat / loop / goal units (each re-spawned by its own scheduler — see
//! [`crate::gateway::resume_coordinator::has_own_scheduler`]), a hand-typed
//! message has no regenerator. This module is the sidecar that closes that
//! gap.
//!
//! The shape is deliberately copied from
//! [`crate::builtin_tools::process_journal`] / `background_persistence`,
//! which solve the identical problem for background bash jobs and sub-agents:
//!
//! * layout `<dir>/run-<run_id>/state.json`, atomically rewritten via
//!   [`crate::utils::atomic_io::write_atomic`] — once at enqueue, once at the
//!   terminal tombstone;
//! * `Queued` permits recovery under the existing fire gate. `ReviewOnly`
//!   retains input without replaying live approval or cancellation authority.
//! * `Admitted` is committed before execution. The input remains available for
//!   review if the process stops before the run writes its own terminal state.
//! * `Settled` closes a known terminal outcome. Boot may sweep settled entries
//!   after seven days. It never sweeps unresolved inputs.
//!
//! # Reinjection preserves the lane invariants for free
//!
//! Boot reinjection re-enters through the ordinary arrival path —
//! `super::register_run` + `super::deliver_with_ticket` — so the survivor
//! gets a *fresh* ticket with a fresh monotonic `enqueued_at`. No original
//! timestamp is restored, and none is needed: the interrupt-burst predicate
//! (`steering::interrupt_targets_an_unseen_run`) compares the ticket's
//! `waiting_since` against the *current* run's `admitted_at`, both of which
//! are this-process instants after a restart. A survivor re-registered before
//! its lane-mate is admitted still counts as "was already waiting", so the
//! Round-8 burst protection holds unchanged.
//!
//! # What is deliberately NOT persisted
//!
//! * Inline attachment bytes beyond `MAX_INLINE_ATTACHMENT_BYTES`: the
//!   whole record is skipped (with a `warn`) rather than written truncated —
//!   a reinjected message that silently lost its images is a lie of the same
//!   kind this module exists to remove. Reference-style attachments
//!   (`path`/`url`) persist as-is.
//! * The `pending_media` shared buffer is in-memory only. Owned worktree
//!   bindings are not eligible for the queue; ordinary paths retain their wire form.
//! * The payload is **not** secret-masked: it must round-trip byte-exact or
//!   the reinjected run answers a different message than the user typed. The
//!   journal lives under the same trust domain as the session transcript
//!   store (`~/.aleph`), which already holds the same text.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use crate::gateway::channel::Attachment;
use crate::gateway::handoff::{desktop_key, restore_turn, AdmittedTurn};
use crate::gateway::model_override::ModelOverride;
use crate::gateway::telecom::{MarkerRestore, PersistedTelecomMarker};
use crate::session::events::RunHandoff;
use crate::sync_primitives::Mutex;

/// Cap on summed inline attachment bytes (`Attachment.data`) a record may
/// carry. Past it the message is not persisted at all — see the module doc.
const MAX_INLINE_ATTACHMENT_BYTES: usize = 256 * 1024;

/// Settled journal directories older than this are swept at boot.
const SETTLED_RETENTION: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);

/// Where the journal lives. `None` until [`init`] — every entry point is a
/// zero-I/O no-op before that (mirrors `process_journal::STORE_DIR`).
static STORE_DIR: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));

// Rebuilt from the journal before reinjection. A queued /btw record has the
// same addressed chat as a normal message even when neither has a live ticket.
static PENDING_DESKTOP: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(in crate::gateway) fn desktop_pending(session: &str) -> bool {
    PENDING_DESKTOP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .any(|addressed| addressed == session)
}

#[cfg(test)]
thread_local! {
    static SANDBOX: tempfile::TempDir = tempfile::tempdir().unwrap();
    static TEST_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

fn store_dir() -> Option<PathBuf> {
    #[cfg(test)]
    {
        // Parallel unit tests use a private file-backed journal for each test thread.
        Some(
            TEST_DIR
                .with(|dir| dir.borrow().clone())
                .unwrap_or_else(|| SANDBOX.with(|dir| dir.path().to_owned())),
        )
    }
    #[cfg(not(test))]
    {
        STORE_DIR.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// The serializable subset of `RunRequest` the wait lane needs to re-deliver
/// a queued message after a restart.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueuedRunPayload {
    /// The run this message would become (the id the client already knows).
    pub run_id: String,
    /// Lane key: the session the run will **execute** on — for a `/btw` side
    /// question this is the derived session, not the addressed one. Stored
    /// explicitly so reinjection never re-derives it against a future,
    /// possibly changed, derivation rule.
    pub lane_key: String,
    /// The session the message was **addressed** to (receipts and the
    /// run→session visibility seed resolve against this one).
    pub addressed_session_key: String,
    /// Message text.
    pub input: String,
    /// Request metadata (slash-mode stamps, origin identity, locale, …).
    pub metadata: HashMap<String, String>,
    /// Optional per-run timeout override.
    pub timeout_secs: Option<u64>,
    /// Per-run workspace override (project mode), if any.
    pub workspace_override: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_evidence: Option<crate::session::events::WorkspaceEvidence>,
    /// Per-run Think→Act iteration cap override, if any.
    pub max_iterations_override: Option<u32>,
    /// Chat-window model pin, if any.
    pub model_override: Option<ModelOverride>,
    /// Attachments (reference-style or small inline payloads).
    pub attachments: Vec<Attachment>,
    /// `i18n::Locale` wire tag for queue-stage failure receipts.
    pub locale: Option<String>,
    /// Wall-clock enqueue time, for boot ordering only. Never fed back into
    /// the monotonic `Ticket.enqueued_at` — see the module doc.
    pub enqueued_at_ms: i64,
    /// Server-authored, versioned telecom-provenance marker. Written ONLY by
    /// [`QueuedRunPayload::from_request`] from `RunRequest.telecom_public`;
    /// absent in records written before it existed (reads back as
    /// `Legacy`, which reports its own limitation and is never re-serialised
    /// as `Ordinary`). Not authorization: reinjection restores it onto the
    /// `RunRequest` and nothing else consumes it yet.
    #[serde(default, skip_serializing_if = "PersistedTelecomMarker::is_legacy")]
    pub telecom_marker: PersistedTelecomMarker,
    /// Server admission for this queued input, independent of request metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<RunHandoff>,
}

/// The lifecycle of one journaled message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum QueuedPhase {
    /// Legacy entries predate the separate replay marker.
    Queued,
    /// Only the marker for this reservation and these exact bytes permits replay.
    PendingReplay(uuid::Uuid),
    /// Stored without the live cancellation grant. Never replay or sweep it on boot.
    ReviewOnly,
    /// The slot was claimed but its worker has not yet reported an outcome.
    Admitted,
    /// Closed. The reason is recorded, never the payload erased.
    Settled,
}

impl QueuedRunPayload {
    /// Snapshot a to-be-queued request. Single constructor so the two spawn
    /// seams cannot drift on which fields persist — and so the **lane key is
    /// derived exactly the way [`super::register_run`] derives it** (a `/btw`
    /// side question's lane is its execution session, not the addressed one;
    /// getting this wrong re-queues a side question behind the very run it
    /// asks about).
    #[must_use]
    pub fn from_request(
        request: &crate::gateway::execution_engine::RunRequest,
        locale: crate::gateway::i18n::Locale,
    ) -> Option<Self> {
        use crate::sandbox::context::ExecWorkspace;
        let workspace_override = match &request.workspace_override {
            Some(ExecWorkspace::OwnedWorktree(_)) => return None,
            Some(ExecWorkspace::Directory(path) | ExecWorkspace::UnverifiedDirectory(path)) => {
                path.to_str()?;
                Some(path.clone())
            }
            None => None,
        };
        let lane = crate::gateway::btw::execution_session(&request.session_key, &request.metadata);
        let handoff = if desktop_key(&request.session_key) {
            let Some(turn) = AdmittedTurn::capture(&request.run_id, &request.session_key) else {
                tracing::warn!(run_id = %request.run_id, "busy-queue: missing desktop admission; not journaled");
                return None;
            };
            // A waiter brings new input. It never resumes a previous human turn.
            Some(RunHandoff {
                seed_turn_id: None,
                ..turn.run_handoff()
            })
        } else {
            None
        };
        let locale = crate::gateway::i18n::resolve_delivery_locale(
            request.metadata.get("locale").map(String::as_str),
            Some(locale.tag()),
        );
        Some(Self {
            handoff,
            run_id: request.run_id.clone(),
            lane_key: lane.to_key_string(),
            addressed_session_key: request.session_key.to_key_string(),
            input: request.input.clone(),
            metadata: request.metadata.clone(),
            timeout_secs: request.timeout_secs,
            workspace_override,
            workspace_evidence: Some(super::workspace_evidence(request)),
            max_iterations_override: request.max_iterations_override,
            model_override: request.model_override.clone(),
            attachments: request.attachments.clone(),
            locale: Some(locale.tag().to_owned()),
            enqueued_at_ms: crate::session::events::now_ms(),
            // The single write entry for the telecom marker (census test in
            // `persisted_marker`): both spawn seams reach it only through here.
            telecom_marker: PersistedTelecomMarker::capture(request.telecom_public.as_ref()),
        })
    }
}

/// Why a journaled message closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettleReason {
    /// `mark_admitted` removed the input from replay before execution.
    Admitted,
    /// `/stop` purged the lane, or a run-scoped abort reached it.
    Purged,
    /// `cancel_queued_run`: an explicit stop by run id.
    Cancelled,
    /// The wait outlived `max_wait_secs`.
    TimedOut,
    /// The delivery attempt ran and returned (any verdict) without the record
    /// having closed at admission — e.g. the gate refused for a non-busy
    /// reason. Belt-and-braces twin of [`SettleReason::Admitted`].
    AttemptConcluded,
    /// Round 11 (N10): at boot reinjection the person the queued message acts
    /// for was deactivated or deleted. Tombstoned rather than left queued,
    /// which would re-ask on every boot forever.
    AuthorityRefused,
}

#[derive(Debug, Serialize, Deserialize)]
struct JournalEntry {
    phase: QueuedPhase,
    reason: Option<SettleReason>,
    /// The sentence behind `reason`, when the closer had one worth keeping —
    /// today only [`SettleReason::AuthorityRefused`], whose detail names the
    /// person refused and whether they were deactivated or are gone (a warn
    /// log alone does not answer "what happened to my message" a day later).
    /// Absent in entries written before it existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    payload: QueuedRunPayload,
}

impl JournalEntry {
    fn addresses_desktop(&self) -> bool {
        crate::gateway::router::SessionKey::from_key_string(&self.payload.addressed_session_key)
            .as_ref()
            .is_some_and(desktop_key)
    }
}

/// Enable persistence rooted at `dir` (created if missing). Until this runs,
/// no queued message can be acknowledged.
pub fn init(dir: PathBuf) {
    if let Err(e) = std::fs::create_dir_all(&dir) {
        *STORE_DIR.lock().unwrap_or_else(|e| e.into_inner()) = None;
        tracing::warn!(error = %e, dir = %dir.display(), "busy-queue journal disabled (cannot create dir)");
        return;
    }
    let mut pending = PENDING_DESKTOP.lock().unwrap_or_else(|e| e.into_inner());
    *pending = entries(&dir)
        .filter(|(_, entry, _)| {
            matches!(
                entry.phase,
                QueuedPhase::Queued | QueuedPhase::PendingReplay(_)
            ) && entry.addresses_desktop()
        })
        .map(|(_, entry, _)| (entry.payload.run_id, entry.payload.addressed_session_key))
        .collect();
    *STORE_DIR.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir);
}

/// Whether the journal has been initialized. A write can still fail.
#[must_use]
pub fn is_armed() -> bool {
    store_dir().is_some()
}

fn entry_dir(root: &std::path::Path, run_id: &str) -> PathBuf {
    // run_id is gateway-minted (uuid-ish) but a derived-session key is not —
    // keep only path-safe characters regardless of what a future caller hands
    // in. The full id stays inside the JSON; the directory name only needs to
    // be unique and safe.
    let safe: String = run_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    root.join(format!("run-{safe}"))
}

#[cfg(feature = "test-helpers")]
tokio::task_local! {
    static BEFORE_QUEUE_PUBLISH: fn();
    static BEFORE_DIRECTORY_SYNC: fn(&std::path::Path) -> std::io::Result<()>;
}

#[cfg(feature = "test-helpers")]
#[doc(hidden)]
pub fn with_before_queue_publish<T>(hook: fn(), write: impl FnOnce() -> T) -> T {
    BEFORE_QUEUE_PUBLISH.sync_scope(hook, write)
}

#[cfg(feature = "test-helpers")]
#[doc(hidden)]
pub fn with_before_directory_sync<T>(
    hook: fn(&std::path::Path) -> std::io::Result<()>,
    write: impl FnOnce() -> T,
) -> T {
    BEFORE_DIRECTORY_SYNC.sync_scope(hook, write)
}

fn write_entry(root: &std::path::Path, entry: &JournalEntry) -> std::io::Result<()> {
    let dir = entry_dir(root, &entry.payload.run_id);
    let bytes = serde_json::to_vec_pretty(entry)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if entry.reason.is_none() {
        // Reserve the key without overwriting a concurrent, settled or ambiguous write.
        std::fs::create_dir(&dir)?;
    }
    use crate::session::continuity::{export::FileChange, PublicFact, Source};
    let phase = match entry.phase {
        QueuedPhase::Queued | QueuedPhase::PendingReplay(_) => "queued",
        QueuedPhase::ReviewOnly => "review",
        QueuedPhase::Admitted => "admitted",
        QueuedPhase::Settled => "settled",
    };
    let change = FileChange {
        source: Source::Queue,
        native_id: &entry.payload.run_id,
        session: &entry.payload.addressed_session_key,
        creating: entry.reason.is_none(),
        payload: PublicFact::Queue {
            phase: phase.to_owned(),
            reason: entry.reason,
            attachments: entry
                .payload
                .attachments
                .iter()
                .map(|a| a.id.clone())
                .collect(),
        },
    };
    change.write(&dir, &bytes, |bytes| {
        publish_entry(root, &dir, entry, bytes)
    })
}

fn publish_entry(
    root: &std::path::Path,
    dir: &std::path::Path,
    entry: &JournalEntry,
    bytes: &[u8],
) -> std::io::Result<()> {
    let pending = entry
        .addresses_desktop()
        .then(|| PENDING_DESKTOP.lock().unwrap_or_else(|e| e.into_inner()));
    crate::utils::atomic_io::write_atomic_checked(&dir.join("state.json"), bytes, || {
        #[cfg(feature = "test-helpers")]
        let _ = BEFORE_QUEUE_PUBLISH.try_with(|pause| pause());
        Ok(())
    })?;
    if let Err(error) = sync_entry_dirs(root, dir, "state.json") {
        // Rename succeeded. Check the entire reservation, including its input and scope.
        // Visibility alone cannot establish durability, so never enable replay here.
        let visible = std::fs::read(dir.join("state.json")).is_ok_and(|saved| saved == bytes);
        tracing::warn!(run_id = %entry.payload.run_id, visible, %error, "queue publication durability unknown");
        return Err(error);
    }
    if matches!(entry.phase, QueuedPhase::PendingReplay(_)) {
        // The full input is already durable. Missing derived state leaves it for review.
        let marker = replay_marker(bytes);
        if let Err(error) = crate::utils::atomic_io::write_atomic(&dir.join("replay"), &marker)
            .and_then(|()| sync_entry_dirs(root, dir, "replay"))
        {
            tracing::warn!(run_id = %entry.payload.run_id, %error, "durable queue input has uncertain replay marker");
        }
    }
    if let Some(mut pending) = pending {
        let payload = &entry.payload;
        match entry.phase {
            QueuedPhase::Queued | QueuedPhase::PendingReplay(_) => {
                pending.insert(
                    payload.run_id.clone(),
                    payload.addressed_session_key.clone(),
                );
            }
            QueuedPhase::Settled | QueuedPhase::ReviewOnly | QueuedPhase::Admitted => {
                pending.remove(&payload.run_id);
            }
        }
    }
    Ok(())
}

fn replay_marker(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).into()
}

fn sync_entry_dirs(
    root: &std::path::Path,
    dir: &std::path::Path,
    _name: &str,
) -> std::io::Result<()> {
    #[cfg(feature = "test-helpers")]
    if let Ok(result) = BEFORE_DIRECTORY_SYNC.try_with(|check| check(&dir.join(_name))) {
        result?;
    }
    // The generic atomic writer treats directory sync as best effort.
    crate::utils::atomic_io::sync_directory(dir)?;
    crate::utils::atomic_io::sync_directory(root)?;
    if let Some(parent) = root.parent() {
        crate::utils::atomic_io::sync_directory(parent)?;
    }
    Ok(())
}

#[must_use]
pub fn record_enqueued(payload: QueuedRunPayload) -> bool {
    record(payload, QueuedPhase::PendingReplay(uuid::Uuid::new_v4()))
}

#[must_use]
pub(super) fn record_for_review(payload: QueuedRunPayload) -> bool {
    record(payload, QueuedPhase::ReviewOnly)
}

fn record(payload: QueuedRunPayload, phase: QueuedPhase) -> bool {
    let Some(root) = store_dir() else {
        return false;
    };
    if payload.run_id.is_empty()
        || payload.lane_key.is_empty()
        || payload.addressed_session_key.is_empty()
    {
        return false;
    }
    let inline_bytes: usize = payload
        .attachments
        .iter()
        .filter_map(|a| a.data.as_ref().map(Vec::len))
        .sum();
    let cap = if phase == QueuedPhase::ReviewOnly {
        super::PANEL_ATTACHMENT_BYTES
    } else {
        MAX_INLINE_ATTACHMENT_BYTES
    };
    if inline_bytes > cap {
        tracing::warn!(
            run_id = %payload.run_id,
            inline_bytes,
            cap,
            "queued message NOT journaled: inline attachments exceed the byte cap"
        );
        return false;
    }
    let entry = JournalEntry {
        phase,
        reason: None,
        detail: None,
        payload,
    };
    let run_id = entry.payload.run_id.clone();
    if let Err(e) = write_entry(&root, &entry) {
        tracing::warn!(run_id = %run_id, error = %e, "busy-queue journal write failed");
        return false;
    }
    true
}

/// Tombstone a journaled message. Idempotent (the admission arm and the spawn
/// seam both close a record on the normal path), and a no-op for a run_id the
/// journal never saw (unarmed, cap-skipped, or pre-feature).
pub fn record_settled(run_id: &str, reason: SettleReason) {
    settle_entry(run_id, reason, None);
}

/// [`record_settled`] with the sentence behind the reason kept on the
/// tombstone (see `JournalEntry::detail`).
pub fn record_settled_because(run_id: &str, reason: SettleReason, detail: &str) {
    settle_entry(run_id, reason, Some(detail.to_string()));
}

pub(super) fn record_admission(run_id: &str) -> bool {
    settle_entry(run_id, SettleReason::Admitted, None)
}

fn settle_entry(run_id: &str, reason: SettleReason, detail: Option<String>) -> bool {
    let Some(root) = store_dir() else {
        return false;
    };
    let path = entry_dir(&root, run_id).join("state.json");
    let Ok(bytes) = std::fs::read(&path) else {
        return false; // never journaled — the common case is uninteresting
    };
    let mut entry: JournalEntry = match serde_json::from_slice(&bytes) {
        Ok(e) => e,
        Err(e) => {
            tracing::warn!(run_id = %run_id, error = %e, "busy-queue journal entry unreadable; leaving as-is");
            return false;
        }
    };
    if entry.payload.run_id != run_id || entry.phase == QueuedPhase::Settled {
        return false;
    }
    entry.phase = match reason {
        SettleReason::Admitted if entry.reason.is_some() => return false,
        SettleReason::Admitted => QueuedPhase::Admitted,
        // A gate failure before durable admission owes the user a recoverable input.
        SettleReason::AttemptConcluded if entry.phase != QueuedPhase::Admitted => {
            QueuedPhase::ReviewOnly
        }
        _ => QueuedPhase::Settled,
    };
    entry.reason = Some(reason);
    entry.detail = detail;
    if let Err(e) = write_entry(&root, &entry) {
        tracing::warn!(run_id = %run_id, error = %e, "busy-queue tombstone write failed");
        return false;
    }
    true
}

// Called under the lane mutex, after async authority checks. A stale scan
// cannot enqueue a second copy after the first ticket crossed admission.
pub(super) fn still_queued(payload: &QueuedRunPayload) -> bool {
    let Some(root) = store_dir() else {
        return false;
    };
    let dir = entry_dir(&root, &payload.run_id);
    let Ok(bytes) = std::fs::read(dir.join("state.json")) else {
        return false;
    };
    let Ok(entry) = serde_json::from_slice::<JournalEntry>(&bytes) else {
        return false;
    };
    replayable(&entry, &dir, &bytes)
        && serde_json::to_value(&entry.payload).is_ok_and(|saved| {
            serde_json::to_value(payload).is_ok_and(|candidate| candidate == saved)
        })
}

fn replayable(entry: &JournalEntry, dir: &std::path::Path, bytes: &[u8]) -> bool {
    entry.reason.is_none()
        && match entry.phase {
            QueuedPhase::Queued => true,
            QueuedPhase::PendingReplay(_) => {
                std::fs::read(dir.join("replay")).is_ok_and(|marker| marker == replay_marker(bytes))
            }
            _ => false,
        }
}

fn entries(
    root: &std::path::Path,
) -> impl Iterator<Item = (std::fs::DirEntry, JournalEntry, Vec<u8>)> {
    let read = std::fs::read_dir(root).inspect_err(|error| {
        tracing::warn!(%error, "busy-queue journal directory unreadable");
    });
    read.into_iter().flatten().filter_map(|entry| {
        let entry = entry.ok()?;
        let path = entry.path().join("state.json");
        let bytes = std::fs::read(&path).ok()?;
        let record = serde_json::from_slice(&bytes).inspect_err(|error| {
            tracing::warn!(path = %path.display(), %error, "busy-queue journal entry unreadable; skipped");
        }).ok()?;
        Some((entry, record, bytes))
    })
}

pub(super) fn purge_desktop(session_key: &str) {
    let Some(root) = store_dir() else { return };
    for (_, entry, _) in entries(&root) {
        if matches!(
            entry.phase,
            QueuedPhase::Queued | QueuedPhase::PendingReplay(_)
        ) && entry.payload.addressed_session_key == session_key
            && !super::lock()
                .get(&entry.payload.lane_key)
                .is_some_and(|lane| lane.settling.contains(&entry.payload.run_id))
        {
            record_settled(&entry.payload.run_id, SettleReason::Purged);
        }
    }
}

/// Survivors to re-deliver at boot: every still-`Queued` record, oldest first.
///
/// Also sweeps settled entries older than `SETTLED_RETENTION` — the one
/// place deletion happens, so the tombstone history survives long enough to
/// answer "what happened to my message" without growing the journal forever.
///
/// The caller reinjects each survivor through the ordinary arrival path
/// ([`super::register_run`] + [`super::deliver_with_ticket`]); sessions whose
/// work re-spawns on its own scheduler
/// ([`crate::gateway::resume_coordinator::has_own_scheduler`]) must be skipped
/// by the caller, or the message would be driven twice.
#[must_use]
pub fn survivors() -> Vec<QueuedRunPayload> {
    let Some(root) = store_dir() else {
        return Vec::new();
    };
    let mut out: Vec<QueuedRunPayload> = Vec::new();
    let now = std::time::SystemTime::now();
    for (entry, record, bytes) in entries(&root) {
        match record.phase {
            _ if entry.path() == entry_dir(&root, &record.payload.run_id)
                && replayable(&record, &entry.path(), &bytes) =>
            {
                out.push(record.payload)
            }
            QueuedPhase::Queued
            | QueuedPhase::PendingReplay(_)
            | QueuedPhase::ReviewOnly
            | QueuedPhase::Admitted => {
                tracing::info!(run_id = %record.payload.run_id, "queued input retained for review without automatic delivery");
            }
            QueuedPhase::Settled => {
                let old = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| now.duration_since(t).ok())
                    .is_some_and(|age| age > SETTLED_RETENTION);
                if old {
                    let _ = crate::session::continuity::export::remove_journal_entry(&entry.path());
                }
            }
        }
    }
    out.sort_by_key(|p| p.enqueued_at_ms);
    out
}

// ============================================================================
// Boot reinjection
// ============================================================================

/// Rebuild a journaled message's `RunRequest` under the fire-time grant for
/// its session `row` (round 11, N10; ruling b). The request is built FROM the
/// admitted metadata ([`crate::gateway::fire_gate::admit_session_metadata`]),
/// and `reinject_survivors` executes exactly the request returned here — there
/// is no second copy of the payload's metadata a stamp could miss.
/// `multi_user` is the room floor's mode (`fire_gate::authorize_session_run`).
pub(crate) fn admit_reinjection<R>(
    resolve: R,
    multi_user: impl FnOnce() -> bool,
    row: Option<&crate::gateway::session_store::types::SessionMetadata>,
    payload: &QueuedRunPayload,
    session_key: &crate::routing::session_key::SessionKey,
) -> Result<crate::gateway::execution_engine::RunRequest, crate::gateway::fire_gate::FireStop>
where
    R: FnOnce(crate::scope::authority::FireSubject<'_>) -> crate::scope::authority::FireAuthority,
{
    let workspace_evidence = payload.workspace_evidence.clone().unwrap_or_else(|| {
        crate::session::events::WorkspaceEvidence::legacy(
            payload
                .workspace_override
                .as_deref()
                .and_then(std::path::Path::to_str),
        )
    });
    let workspace = workspace_evidence
        .verified_path()
        .map_err(|reason| crate::gateway::fire_gate::FireStop::Refused(reason.to_owned()))?;
    let binding = super::directory_binding(&payload.metadata)
        .map_err(|reason| crate::gateway::fire_gate::FireStop::Refused(reason.into()))?;
    if binding.is_some() || workspace_evidence.directory_binding().is_some() {
        let expected = crate::session::events::WorkspaceEvidence::capture(
            payload.workspace_override.as_deref(),
        )
        .with_session_directory(binding.as_ref());
        if workspace_evidence != expected
            || payload
                .metadata
                .get("project_root")
                .is_some_and(|path| Some(path.as_str()) != workspace)
        {
            return Err(crate::gateway::fire_gate::FireStop::Refused(
                "Queued workspace and session directory evidence disagree.".into(),
            ));
        }
    }
    // Provenance first: an unrecognised / corrupt marker must never run as an
    // ordinary message, whatever the fire-time grant would say. Refused is
    // tombstoned by the caller (same arm as an authority refusal; the detail
    // keeps the sentence). Legacy records restore as `None` (reported by the
    // caller via `limitation()`); no `known_telecom` guess is made from
    // metadata / session key / source channel.
    let telecom_public = match payload.telecom_marker.restore() {
        MarkerRestore::Ordinary | MarkerRestore::LegacyUnproven => None,
        MarkerRestore::Public(ctx) => Some(ctx),
        MarkerRestore::Refuse(reason) => {
            return Err(crate::gateway::fire_gate::FireStop::Refused(reason));
        }
    };
    let mut granted = false;
    let mut metadata = crate::gateway::fire_gate::admit_session_metadata(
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
        payload.metadata.clone(),
    )?;
    super::verify_directory_replay(
        &metadata,
        workspace.map(std::path::Path::new),
        session_key,
        row,
        granted,
        false,
    )
    .map_err(|reason| crate::gateway::fire_gate::FireStop::Refused(reason.into()))?;
    // Legacy records may have the snapshot only in metadata or only on the payload.
    let locale = crate::gateway::i18n::resolve_delivery_locale(
        payload
            .locale
            .as_deref()
            .or_else(|| metadata.get("locale").map(String::as_str)),
        Some(crate::gateway::i18n::delivery_locale().tag()),
    );
    metadata.insert("locale".into(), locale.tag().into());
    Ok(crate::gateway::execution_engine::RunRequest {
        run_id: payload.run_id.clone(),
        input: payload.input.clone(),
        session_key: session_key.clone(),
        timeout_secs: payload.timeout_secs,
        metadata,
        attachments: payload.attachments.clone(),
        pending_media: Default::default(),
        workspace_override: workspace
            .map(|path| crate::sandbox::context::ExecWorkspace::Directory(PathBuf::from(path))),
        max_iterations_override: payload.max_iterations_override,
        model_override: payload.model_override.clone(),
        telecom_public,
        telecom_authority: None,
    })
}

#[cfg(test)]
fn queued_id(run_id: &str) -> bool {
    let Some(root) = store_dir() else {
        return false;
    };
    std::fs::read(entry_dir(&root, run_id).join("state.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<JournalEntry>(&bytes).ok())
        .is_some_and(|entry| {
            matches!(
                entry.phase,
                QueuedPhase::Queued | QueuedPhase::PendingReplay(_)
            ) && entry.payload.run_id == run_id
        })
}

struct Reinjection {
    request: crate::gateway::execution_engine::RunRequest,
    agent: std::sync::Arc<crate::gateway::agent_instance::AgentInstance>,
    turn: Option<AdmittedTurn>,
}

async fn prepare_reinjection(
    payload: &QueuedRunPayload,
    session_key: &crate::gateway::router::SessionKey,
    registry: &std::sync::Arc<crate::gateway::agent_instance::AgentRegistry>,
    resolve: impl Fn(crate::scope::authority::FireSubject<'_>) -> crate::scope::authority::FireAuthority,
) -> Result<Reinjection, crate::gateway::fire_gate::FireStop> {
    use crate::gateway::{fire_gate::FireStop, handoff::HandoffError};

    // The original agent may have been removed. The saved target still has
    // access to the shared session store, even on a switched chat.
    let target = payload
        .handoff
        .as_ref()
        .map_or(session_key.agent_id(), |proof| proof.agent_id.as_str());
    let agent = registry
        .get(target)
        .await
        .ok_or_else(|| FireStop::Unknown(format!("agent {target} unavailable")))?;
    let (turn, agent) = if desktop_key(session_key) {
        let sessions = agent.session_store();
        let restored =
            restore_turn(&sessions, registry, session_key, payload.handoff.as_ref()).await;
        // Forbidden also covers visibility and agent policy. Only a confirmed
        // refusal of the recorded owner closes the record.
        if matches!(restored, Err(HandoffError::Forbidden)) {
            let row = sessions.get_metadata(session_key).await.ok().flatten();
            if let Some(row) = row.filter(|row| {
                row.key == payload.addressed_session_key
                    && row.owner_user_id.as_deref().is_some_and(|owner| {
                        !owner.is_empty()
                            && payload
                                .handoff
                                .as_ref()
                                .is_none_or(|proof| proof.owner_user_id == owner)
                    })
            }) {
                crate::gateway::fire_gate::admit_session_metadata(
                    &resolve,
                    || false,
                    Some(&row),
                    HashMap::new(),
                )?;
            }
        }
        restored
            .map_err(|error| FireStop::Unknown(format!("desktop admission failed: {error:?}")))?
    } else {
        (None, agent)
    };
    let row = agent
        .session_store()
        .get_metadata(session_key)
        .await
        .map_err(|error| FireStop::Unknown(format!("session row unreadable: {error}")))?;
    if turn.is_some() && row.is_none() {
        return Err(FireStop::Unknown("desktop session disappeared".into()));
    }
    let request = admit_reinjection(
        resolve,
        crate::gateway::security::store::slot::multi_user,
        row.as_ref(),
        payload,
        session_key,
    )?;
    Ok(Reinjection {
        request,
        agent,
        turn,
    })
}

fn stop_reinjection(run_id: &str, stop: crate::gateway::fire_gate::FireStop) {
    use crate::gateway::fire_gate::FireStop;
    #[cfg(test)]
    if let Some(key) = PURGE_ON_STOP.take() {
        super::purge(&key);
    }
    match stop {
        FireStop::Refused(reason) => {
            tracing::warn!(run_id, %reason, "busy-queue reinject: authority refused; tombstoning the record");
            record_settled_because(run_id, SettleReason::AuthorityRefused, &reason);
        }
        FireStop::Unknown(reason) => {
            tracing::warn!(run_id, %reason, "busy-queue reinject: admission unverified");
        }
    }
}

#[cfg(test)]
thread_local! {
    // Interleave a clear after the permission check, inside stop processing.
    static PURGE_ON_STOP: std::cell::Cell<Option<String>> = const { std::cell::Cell::new(None) };
}

/// Re-deliver the journaled survivors `select` admits through the ordinary
/// arrival path; the rest stay journaled for a later call.
///
/// Called at gateway boot, after the event bus exists, around the
/// `ResumeCoordinator` scan: once right after the scan is launched, for every
/// survivor whose session the scan will not visit, and once after it settles,
/// for the survivors of the sessions it did (`ResumeLaunch::pending`). A
/// survivor is by construction a message that never became a run, so it is
/// never the run being resumed — but a survivor for the SAME session as a
/// resume candidate collides at admission: `ExecutionEngine::admit_run` knows
/// nothing about a resume still waiting on its `max_concurrent` permit, so it
/// would admit the survivor first and the later resume would append its
/// boundary repair into a live run and be refused. Holding those survivors
/// until the scan settles is what the split is for. Returns how many messages
/// this call re-queued.
///
/// Per survivor, in this order: a `has_own_scheduler` session is skipped for
/// good — cron / heartbeat / loop / goal / team units re-spawn on their own
/// schedulers, and re-delivering their queued input here would double-drive
/// them; then a survivor `select` declines is left journaled exactly as
/// found, for the next call (the predicate sees the parsed key — compare it
/// whole, `to_key_string() ==` or set membership, never by substring); then
/// fire-time authority (round 11): refused ⇒ tombstoned
/// (`SettleReason::AuthorityRefused`), unknown ⇒ left journaled for the next
/// call. What remains has its `RunRequest` rebuilt from the journaled payload
/// (`pending_media` starts empty; see the module doc), emits through the
/// gateway bus plus the origin-channel fanout when the session has a bound
/// route (the same two-arm shape as `ResumeCoordinator::retrigger`, so a
/// channel user's re-delivered message still answers back to the channel),
/// and re-enters the lane via [`super::register_run`] + the shared
/// [`super::deliver_with_ticket`] loop — the fresh ticket's fresh
/// `enqueued_at` is *why* the burst/interrupt predicates need no special
/// casing (module doc, "Reinjection preserves the lane invariants").
///
/// A survivor whose session key no longer parses, or whose agent is gone, is
/// logged and left in the journal (a later boot with the agent restored can
/// still deliver it) rather than silently tombstoned.
pub async fn reinject_survivors(
    adapter: std::sync::Arc<dyn crate::gateway::execution_adapter::ExecutionAdapter>,
    registry: std::sync::Arc<crate::gateway::agent_instance::AgentRegistry>,
    bus: std::sync::Arc<crate::gateway::event_bus::GatewayEventBus>,
    cfg: super::BusyQueueConfig,
    select: &(dyn Fn(&crate::routing::session_key::SessionKey) -> bool + Sync),
) -> usize {
    reinject_survivors_with(adapter, registry, bus, cfg, select, |subject| {
        crate::scope::authority::resolve(&subject)
    })
    .await
}

async fn reinject_survivors_with<R>(
    adapter: std::sync::Arc<dyn crate::gateway::execution_adapter::ExecutionAdapter>,
    registry: std::sync::Arc<crate::gateway::agent_instance::AgentRegistry>,
    bus: std::sync::Arc<crate::gateway::event_bus::GatewayEventBus>,
    cfg: super::BusyQueueConfig,
    select: &(dyn Fn(&crate::routing::session_key::SessionKey) -> bool + Sync),
    resolve: R,
) -> usize
where
    R: Fn(crate::scope::authority::FireSubject<'_>) -> crate::scope::authority::FireAuthority
        + Clone
        + Send
        + Sync
        + 'static,
{
    let survivors = survivors();
    if survivors.is_empty() {
        return 0;
    }
    let mut reinjected = 0usize;
    for payload in survivors {
        let run_id = payload.run_id.clone();
        let Some(session_key) = crate::routing::session_key::SessionKey::from_key_string(
            &payload.addressed_session_key,
        ) else {
            tracing::warn!(run_id = %run_id, key = %payload.addressed_session_key,
                "busy-queue reinject: unparsable session key; leaving record queued");
            continue;
        };
        if crate::gateway::resume_coordinator::has_own_scheduler(&session_key) {
            tracing::debug!(run_id = %run_id,
                "busy-queue reinject: session has its own scheduler; skipping");
            continue;
        }
        if !select(&session_key) {
            tracing::debug!(run_id = %run_id,
                "busy-queue reinject: not selected by this pass; leaving record queued");
            continue;
        }
        let desktop = desktop_key(&session_key);
        if payload
            .handoff
            .as_ref()
            .is_some_and(|proof| !desktop || proof.seed_turn_id.is_some())
        {
            tracing::warn!(run_id = %run_id, "busy-queue reinject: incompatible handoff; leaving record queued");
            continue;
        }
        let Reinjection { request, agent, .. } =
            match prepare_reinjection(&payload, &session_key, &registry, &resolve).await {
                Ok(prepared) => prepared,
                Err(stop) => {
                    stop_reinjection(&run_id, stop);
                    continue;
                }
            };
        if let Some(limit) = payload.telecom_marker.limitation() {
            tracing::info!(run_id = %run_id, limitation = limit, "busy-queue reinject: provenance limitation");
        }
        // Live frames go on the bus; the final answer additionally fans out to
        // the bound origin channel when one exists (Panel-only sessions ride
        // the bus alone). Mirrors `ResumeCoordinator::retrigger`.
        //
        // A `/btw` survivor (lane key ≠ addressed key ⇒ derived side session)
        // is deliberately NOT fanned out: it opts out by rule, as the resume
        // coordinator does for a replayed stamp, because a re-delivered side
        // answer must not land on the origin channel unmarked
        // (`format_side_answer`'s doc carries the census of every
        // `OriginFanoutEmitter` site and which answer each gives).
        //
        // Both keys are read in their current spelling: a record journaled
        // before per-peer DMs had one key carries `agent:a:dm:p`, while the
        // engine admits under `agent:a:peer:p`. A ticket left in the old lane
        // is never found by admission, so the record would never close.
        let current_spelling = |key: &str| {
            crate::gateway::session_store::migration::per_peer_dm_alias_target(key)
                .unwrap_or_else(|| key.to_string())
        };
        let lane_key = current_spelling(&payload.lane_key);
        let addressed_session_key = current_spelling(&payload.addressed_session_key);
        let is_side_question = lane_key != addressed_session_key;
        let base: std::sync::Arc<dyn crate::gateway::event_emitter::EventEmitter + Send + Sync> =
            std::sync::Arc::new(crate::gateway::event_emitter::GatewayEventEmitter::new(
                std::sync::Arc::clone(&bus),
            ));
        let emitter: std::sync::Arc<dyn crate::gateway::event_emitter::EventEmitter + Send + Sync> =
            if is_side_question {
                base
            } else {
                match crate::gateway::event_emitter::origin_fanout::channel_registry() {
                    Some(reg) => match agent.origin_route(&session_key).await {
                        Some((channel, conversation)) => std::sync::Arc::new(
                            crate::gateway::event_emitter::origin_fanout::OriginFanoutEmitter::new(
                                base,
                                reg,
                                channel,
                                conversation,
                            )
                            .with_derived_origin(),
                        ),
                        None => base,
                    },
                    None => base,
                }
            };
        // Same ordering rule as every other surface: the ticket is taken
        // synchronously, before the spawn. A lane that is somehow already full
        // at boot keeps the record queued for the next boot rather than
        // dropping the message.
        //
        // The lane is the one the record was admitted to, read back from the
        // record instead of derived again here: the derivation rule may move,
        // and a queued message must not follow it onto another session.
        let ticket = super::recovery::claim_waiter(&lane_key, cfg.max_per_session, &payload);
        let Some(ticket) = ticket else {
            tracing::warn!(run_id = %run_id,
                "busy-queue reinject: lane full or run already queued; skipping replay");
            continue;
        };
        // A late pass may have scanned this live submission just before it
        // was admitted or cancelled. Its tombstone wins over the old snapshot.
        if desktop && !still_queued(&payload) {
            tracing::warn!(run_id = %run_id, "busy-queue reinject: queue record no longer confirmed; skipping replay");
            continue;
        }
        let locale = crate::gateway::i18n::Locale::from_run_metadata(&request.metadata);
        let adapter = std::sync::Arc::clone(&adapter);
        let receipt_bus = bus.clone();
        let report = super::run_queued_reporter(
            std::sync::Arc::clone(&emitter),
            payload.run_id.clone(),
            addressed_session_key.clone(),
        );
        // A desktop waiter keeps the original evidence, never the scanned grant.
        enum Replay<R> {
            Desktop(
                QueuedRunPayload,
                std::sync::Arc<crate::gateway::agent_instance::AgentRegistry>,
                R,
            ),
            Ordinary(crate::gateway::execution_engine::RunRequest),
        }
        let replay = if desktop {
            Replay::Desktop(payload, registry.clone(), resolve.clone())
        } else {
            Replay::Ordinary(request)
        };
        tokio::spawn(async move {
            use super::TicketSettlement;
            use crate::gateway::{
                execution_engine::ExecutionError, fire_gate::FireStop, i18n::ReceiptKind,
            };

            // Only the first non-busy attempt ends delivery. Keep preparation
            // failures distinct from errors already reported by the engine.
            let preparation_stop = std::sync::OnceLock::new();
            let mut attempt = || async {
                let prepared = match &replay {
                    Replay::Ordinary(request) => {
                        return adapter
                            .execute(request.clone(), agent.clone(), emitter.clone())
                            .await
                    }
                    Replay::Desktop(payload, registry, resolve) => {
                        prepare_reinjection(payload, &session_key, registry, resolve).await
                    }
                };
                let prepared = prepared.map_err(|stop| {
                    preparation_stop
                        .set(stop)
                        .expect("preparation failure ends delivery");
                    ExecutionError::DeliveryUnconfirmed
                })?;
                AdmittedTurn::scope(
                    prepared.turn,
                    run_id.clone(),
                    adapter.execute(prepared.request, prepared.agent, emitter.clone()),
                )
                .await
            };
            let mut report = report;
            let outcome = super::deliver::deliver_with_cancellation(
                &ticket,
                cfg,
                &mut attempt,
                &mut report,
                None,
            )
            .await;
            let receipt = if let Some(stop) = preparation_stop.into_inner() {
                let (id, message) = match &stop {
                    FireStop::Refused(_) => (
                        "errors.receipt_resume_refused",
                        aleph_i18n::errors::receipt_resume_refused(locale.0),
                    ),
                    FireStop::Unknown(_) => (
                        "errors.receipt_resume_pending",
                        aleph_i18n::errors::receipt_resume_pending(locale.0),
                    ),
                };
                let settle = match stop {
                    FireStop::Refused(_) => Some(|id: &str| stop_reinjection(id, stop)),
                    FireStop::Unknown(_) => {
                        stop_reinjection(&run_id, stop);
                        None
                    }
                };
                match super::settle_waiting_ticket(
                    ticket.session_key(),
                    &run_id,
                    Some(ticket.id()),
                    settle,
                ) {
                    TicketSettlement::Settled(_) => Some((
                        (ReceiptKind::Failed.code(), message),
                        aleph_protocol::receipt::ReceiptDisplay {
                            message_id: Some(id.to_owned()),
                            message_args: None,
                        },
                    )),
                    TicketSettlement::Unconfirmed | TicketSettlement::Cancelled => Some((
                        ExecutionError::Cancelled.user_receipt(locale),
                        Default::default(),
                    )),
                    TicketSettlement::Missing | TicketSettlement::Settling => return,
                }
            } else {
                match &outcome {
                    super::DeliveryOutcome::Executed(_) => {
                        record_settled(&run_id, SettleReason::AttemptConcluded);
                    }
                    super::DeliveryOutcome::TimedOut => {
                        record_settled(&run_id, SettleReason::TimedOut);
                    }
                    super::DeliveryOutcome::Purged => {
                        record_settled(&run_id, SettleReason::Purged);
                    }
                    super::DeliveryOutcome::Rejected => {}
                }
                outcome
                    .user_error(agent.id())
                    .map(|e| (e.user_receipt(locale), e.receipt_kind().display()))
            };
            drop(ticket);
            let Some(((code, message), receipt)) = receipt else {
                return;
            };
            let bus_emitter: std::sync::Arc<
                dyn crate::gateway::event_emitter::EventEmitter + Send + Sync,
            > = std::sync::Arc::new(crate::gateway::event_emitter::GatewayEventEmitter::new(
                receipt_bus,
            ));
            let seq = bus_emitter.next_seq();
            let frame = crate::gateway::event_emitter::StreamEvent::RunError {
                run_id: run_id.clone(),
                seq,
                error: message,
                receipt,
                error_code: Some(code.to_string()),
                // Never-ran frames must self-seed the run→session visibility
                // index — same rule as `spawn_queued_run`'s receipt.
                session_key: Some(addressed_session_key),
            };
            if let Err(err) = bus_emitter.emit(frame).await {
                tracing::warn!(run_id = %run_id, error = %err,
                    "busy-queue reinject: failed to emit queue-stage receipt");
            }
        });
        reinjected += 1;
    }
    if reinjected > 0 {
        tracing::info!(
            reinjected,
            "busy-queue: re-delivered messages queued before a restart"
        );
    }
    reinjected
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(run_id: &str) -> QueuedRunPayload {
        QueuedRunPayload {
            run_id: run_id.to_string(),
            lane_key: "main".to_string(),
            addressed_session_key: "main".to_string(),
            input: "hello".to_string(),
            metadata: HashMap::new(),
            timeout_secs: None,
            workspace_override: None,
            workspace_evidence: None,
            max_iterations_override: None,
            model_override: None,
            attachments: Vec::new(),
            locale: None,
            enqueued_at_ms: 1,
            telecom_marker: PersistedTelecomMarker::Ordinary,
            handoff: None,
        }
    }

    struct TestJournal(Option<PathBuf>);
    impl Drop for TestJournal {
        fn drop(&mut self) {
            TEST_DIR.with(|root| root.replace(self.0.take()));
        }
    }

    fn arm(dir: &std::path::Path) -> TestJournal {
        TestJournal(TEST_DIR.with(|root| root.replace(Some(dir.to_path_buf()))))
    }

    #[test]
    fn a_queued_snapshot_loses_its_claim_after_admission() {
        let tmp = tempfile::tempdir().unwrap();
        let _guard = arm(tmp.path());
        assert!(record_enqueued(payload("boot-queue")));
        let item = survivors().pop().unwrap();
        assert!(record_admission(&item.run_id));
        assert!(super::super::recovery::claim_waiter(&item.lane_key, 4, &item).is_none());
    }

    #[test]
    fn admitted_and_exact_cancellable_inputs_survive_restart_without_reinjection() {
        let tmp = tempfile::tempdir().unwrap();
        {
            let _guard = arm(tmp.path());
            assert!(record_for_review(payload("exact")));
            assert!(record_enqueued(payload("accepted")));
            assert!(record_admission("accepted"));
            assert!(!record_admission("accepted"));
            assert!(record_enqueued(payload("waiting")));
        }
        let _reopened = arm(tmp.path());
        for _ in 0..2 {
            let queued = survivors();
            assert_eq!(queued.len(), 1);
            assert_eq!(queued[0].run_id, "waiting");
            for (run, phase) in [
                ("exact", QueuedPhase::ReviewOnly),
                ("accepted", QueuedPhase::Admitted),
            ] {
                let entry: JournalEntry = serde_json::from_slice(
                    &std::fs::read(entry_dir(tmp.path(), run).join("state.json")).unwrap(),
                )
                .unwrap();
                assert_eq!(entry.phase, phase);
                assert_eq!(entry.payload.run_id, run);
                assert_eq!(entry.payload.input, "hello");
            }
        }
    }

    #[test]
    fn failed_admission_is_recoverable_by_the_same_key_on_reopen() {
        let tmp = tempfile::tempdir().unwrap();
        let path = entry_dir(tmp.path(), "pending").join("state.json");
        let saved = tmp.path().join("unavailable");
        {
            let _guard = arm(tmp.path());
            assert!(record_enqueued(payload("pending")));
            std::fs::rename(&path, &saved).unwrap();
            assert!(!record_admission("pending"));
            std::fs::rename(saved, path).unwrap();
        }
        let _reopened = arm(tmp.path());
        assert_eq!(survivors()[0].run_id, "pending");
        assert!(!record_enqueued(payload("pending")));
        assert_eq!(survivors().len(), 1);
    }

    #[test]
    fn native_journal_accepts_chat_exact_cancellation_and_panel_draft() {
        use super::super::{cancel_queued_run, register_panel_draft, register_run_in_lane};
        let tmp = tempfile::tempdir().unwrap();
        let _journal = arm(tmp.path());
        let mut chat = live_request(None);
        chat.run_id = "native-chat".into();
        chat.session_key = crate::routing::session_key::SessionKey::main("native-journal");
        let lane = chat.session_key.to_key_string();
        let _ticket = register_run_in_lane(&lane, 3, &chat.run_id).unwrap();
        assert!(record_enqueued(
            QueuedRunPayload::from_request(&chat, crate::gateway::i18n::Locale::En).unwrap()
        ));
        let mut managed = chat.clone();
        managed.run_id = "native-managed".into();
        assert!(record_for_review(
            QueuedRunPayload::from_request(&managed, crate::gateway::i18n::Locale::En).unwrap()
        ));
        let mut draft = chat.clone();
        draft.run_id = "native-draft".into();
        let _draft = register_panel_draft(&mut draft, "alice".into(), 3, false).unwrap();
        assert!(cancel_queued_run(&chat.run_id));
        assert!(!cancel_queued_run(&chat.run_id));
        assert_eq!(
            read_reason(tmp.path(), &chat.run_id),
            Some(SettleReason::Cancelled)
        );
        for request in [managed, draft] {
            let bytes =
                std::fs::read(entry_dir(tmp.path(), &request.run_id).join("state.json")).unwrap();
            let saved: JournalEntry = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(saved.phase, QueuedPhase::ReviewOnly);
            assert_eq!(saved.payload.input, request.input);
        }
        assert!(survivors().is_empty());
    }

    #[test]
    fn enqueue_then_survives_then_settles() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _g = arm(tmp.path());
        assert!(record_enqueued(payload("r1")));
        assert_eq!(survivors().len(), 1);
        record_settled("r1", SettleReason::Admitted);
        assert!(
            survivors().is_empty(),
            "a tombstoned record must not reinject"
        );
        // Tombstone is a rewrite, not a deletion — the directory survives.
        assert!(entry_dir(tmp.path(), "r1").join("state.json").exists());
        // Idempotent: a second settle is a no-op, not an error.
        record_settled("r1", SettleReason::Purged);
    }

    /// T09 fix round 1 (M4): an authority tombstone keeps WHO was refused
    /// and why, not only the reason word.
    #[test]
    fn an_authority_tombstone_keeps_the_refusal_sentence() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _g = arm(tmp.path());
        assert!(record_enqueued(payload("r-auth")));
        record_settled_because(
            "r-auth",
            SettleReason::AuthorityRefused,
            "principal gone — author `u-ghost`",
        );
        assert!(survivors().is_empty(), "a refused record must not reinject");
        let bytes = std::fs::read(entry_dir(tmp.path(), "r-auth").join("state.json")).unwrap();
        let entry: JournalEntry = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(entry.reason, Some(SettleReason::AuthorityRefused));
        assert_eq!(
            entry.detail.as_deref(),
            Some("principal gone — author `u-ghost`")
        );
    }

    /// Ruling (b) at the reinjection site: the request `admit_reinjection`
    /// hands back — the one `reinject_survivors` executes — carries the grant
    /// resolved for this row. A member's PERSONAL session, so the member
    /// ceiling (not the room floor) is what supplies `caller_role`.
    #[test]
    fn the_reinjected_request_carries_the_resolved_grant() {
        use crate::gateway::security::store::{SecurityStore, UserRole};
        use crate::scope::authority::resolve_with;

        let users = SecurityStore::in_memory().unwrap();
        users.create_user("u-bob", "Bob", UserRole::Member).unwrap();
        let row = crate::gateway::session_store::types::SessionMetadata {
            owner_user_id: Some("u-bob".into()),
            scope_id: Some("personal:u-bob".into()),
            ..Default::default()
        };
        let key = crate::routing::session_key::SessionKey::Main {
            agent_id: "main".to_string(),
            main_key: crate::routing::session_key::DEFAULT_MAIN_KEY.to_string(),
            epoch: 0,
        };
        let queued = payload("r-bob");
        let request = admit_reinjection(
            |s| resolve_with(Some(&users), &s),
            || true,
            Some(&row),
            &queued,
            &key,
        )
        .expect("an active member's queued message is admitted");
        assert_eq!(request.run_id, "r-bob");
        assert_eq!(
            request.metadata.get("caller_role").map(String::as_str),
            Some("member")
        );
    }

    /// T09 fix round 1 (I4, R-b / R-d): a queued room message is judged by
    /// the person who sent it — the author its payload carries — not by the
    /// room's creator whose row owns the session.
    #[test]
    fn a_queued_room_message_is_judged_by_its_author_not_the_room_creator() {
        use crate::gateway::fire_gate::{authorize_session_run, FireVerdict};
        use crate::gateway::security::store::{SecurityStore, UserRole, UserStatus};
        use crate::scope::authority::resolve_with;

        let room = crate::gateway::session_store::types::SessionMetadata {
            owner_user_id: Some("u-alice".into()),
            scope_id: Some(crate::scope::ScopeId::Project("p-room".into()).render()),
            ..Default::default()
        };
        let mut queued = payload("r-room");
        queued.metadata.insert(
            crate::gateway::execution_engine::AUTHOR_USER_KEY.to_string(),
            "u-bob".to_string(),
        );

        // The creator is gone from the org; the member who spoke is active.
        let users = SecurityStore::in_memory().unwrap();
        users
            .create_user("u-alice", "Alice", UserRole::Admin)
            .unwrap();
        users.create_user("u-bob", "Bob", UserRole::Member).unwrap();
        users
            .update_user("u-alice", None, None, Some(UserStatus::Deactivated))
            .unwrap();
        let mut metadata = queued.metadata.clone();
        assert_eq!(
            authorize_session_run(
                |s| resolve_with(Some(&users), &s),
                || true,
                Some(&room),
                &mut metadata
            ),
            FireVerdict::Proceed,
            "an active member's message runs although the room's creator was deactivated"
        );
        assert_eq!(
            metadata.get("caller_role").map(String::as_str),
            Some("member"),
            "and it runs as the member, not as the creator"
        );

        // The member who spoke is deactivated; the creator is active.
        let users = SecurityStore::in_memory().unwrap();
        users
            .create_user("u-alice", "Alice", UserRole::Admin)
            .unwrap();
        users.create_user("u-bob", "Bob", UserRole::Member).unwrap();
        users
            .update_user("u-bob", None, None, Some(UserStatus::Deactivated))
            .unwrap();
        let mut metadata = queued.metadata.clone();
        assert_eq!(
            authorize_session_run(
                |s| resolve_with(Some(&users), &s),
                || true,
                Some(&room),
                &mut metadata
            ),
            FireVerdict::Refused("principal deactivated — author `u-bob`".into()),
            "a deactivated member's queued message is refused although the creator is active"
        );
    }

    // ---- telecom provenance marker (task-4 queue-provenance slice) --------

    fn sms_context() -> crate::gateway::telecom::TelecomPublicContext {
        use aleph_protocol::telecom_relay::SmsEncoding;
        crate::gateway::telecom::TelecomPublicContext::from_admitted_sms(
            &crate::gateway::telecom::SmsInboundMeta {
                region: "r-secret".into(),
                binding_ref: "b-secret".into(),
                provider_account_id: "acct".into(),
                provider_message_id: "pm".into(),
                envelope_event_id: "ev".into(),
                connection_generation: 4,
                service_address: "+15550001111".into(),
                peer_address: "+15552223333".into(),
                encoding: SmsEncoding::Gsm7,
                segment_count: 1,
                created_at: chrono::Utc::now(),
                expires_at: chrono::Utc::now(),
            },
        )
    }

    fn live_request(
        telecom_public: Option<crate::gateway::telecom::TelecomPublicContext>,
    ) -> crate::gateway::execution_engine::RunRequest {
        crate::gateway::execution_engine::RunRequest {
            run_id: "r-tel".into(),
            input: "hi".into(),
            session_key: crate::routing::session_key::SessionKey::main("main"),
            timeout_secs: None,
            metadata: HashMap::new(),
            attachments: Vec::new(),
            pending_media: Default::default(),
            workspace_override: None,
            max_iterations_override: None,
            model_override: None,
            telecom_public,
            telecom_authority: None,
        }
    }

    /// Reinject `payload` through the real admission function under an active
    /// member row (so the fire-gate itself never refuses).
    fn admit(
        payload: &QueuedRunPayload,
    ) -> Result<crate::gateway::execution_engine::RunRequest, crate::gateway::fire_gate::FireStop>
    {
        use crate::gateway::security::store::{SecurityStore, UserRole};
        let users = SecurityStore::in_memory().unwrap();
        users.create_user("u-bob", "Bob", UserRole::Member).unwrap();
        let row = crate::gateway::session_store::types::SessionMetadata {
            owner_user_id: Some("u-bob".into()),
            scope_id: Some("personal:u-bob".into()),
            ..Default::default()
        };
        let key = crate::routing::session_key::SessionKey::main("main");
        admit_reinjection(
            |s| crate::scope::authority::resolve_with(Some(&users), &s),
            || true,
            Some(&row),
            payload,
            &key,
        )
    }

    #[test]
    fn directory_admission_force_insert_preserves_pinned_drafts_on_conflict() {
        let root = tempfile::tempdir().unwrap();
        let _guard = arm(root.path());
        use crate::gateway::busy_queue::{register_panel_draft, ticket_cancelled};
        let session = crate::routing::session_key::SessionKey::main("directory-force");
        let draft = |id: &str, revision: u64, cwd: Option<&str>| {
            let mut request = live_request(None);
            request.session_key = session.clone();
            request.run_id = id.into();
            request.input = id.into();
            request.workspace_override =
                cwd.map(|path| crate::sandbox::context::ExecWorkspace::Directory(path.into()));
            request.metadata.insert("session_directory".into(), serde_json::json!({
                "revision": revision,
                "selection": cwd.map(|cwd| serde_json::json!({"cwd":cwd,"project_root":"/repo"})),
            }).to_string());
            request
        };
        let mut first = draft("first", 7, Some("/repo/a"));
        let _first = register_panel_draft(&mut first, "alice".into(), 3, false).unwrap();
        let pending = |user, authorized| {
            super::super::pending_for_issuer(&session.to_key_string(), Some(user), authorized)
                .into_iter()
                .find(|row| row.run_id == "first")
                .unwrap()
                .directory
        };
        assert_eq!(
            pending("alice", true).unwrap().cwd.as_deref(),
            Some("/repo/a")
        );
        assert!(pending("alice", false).is_none());
        assert!(pending("bob", true).is_none());
        for (revision, cwd) in [(8, Some("/repo/a")), (7, Some("/repo/b")), (9, None)] {
            let mut next = draft("next", revision, cwd);
            assert!(register_panel_draft(&mut next, "alice".into(), 3, true).is_err());
            assert_eq!(next.input, "next");
            assert!(!ticket_cancelled(&session.to_key_string(), "first"));
        }
        let mut failed = draft("unwritable", 7, Some("/repo/a"));
        std::fs::write(root.path().join("run-unwritable"), b"file").unwrap();
        assert!(register_panel_draft(&mut failed, "alice".into(), 3, true).is_err());
        assert!(!ticket_cancelled(&session.to_key_string(), "first"));
        let mut compatible = draft("same", 7, Some("/repo/a"));
        let _merged = register_panel_draft(&mut compatible, "alice".into(), 3, true).unwrap();
        assert_eq!(compatible.input, "first\n\nsame");
        let path = root.path().join("run-same/state.json");
        assert!(survivors().is_empty());
        let retained: JournalEntry = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(retained.phase, QueuedPhase::ReviewOnly);
        assert_eq!(retained.payload.input, compatible.input);
        assert_eq!(
            retained.payload.metadata[crate::gateway::execution_engine::AUTHOR_USER_KEY],
            "alice"
        );
    }

    #[test]
    fn directory_admission_journal_detects_rewritten_revision_and_missing_evidence() {
        let mut request = live_request(None);
        request.metadata.insert(
            "session_directory".into(),
            serde_json::json!({
                "revision": 5, "selection": null,
            })
            .to_string(),
        );
        let queued =
            QueuedRunPayload::from_request(&request, crate::gateway::i18n::Locale::En).unwrap();
        let mut wire = serde_json::to_value(&queued).unwrap();
        assert_eq!(wire["workspace_evidence"]["revision"], 5);
        let mut restored: QueuedRunPayload = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(
            admit(&restored).unwrap().metadata["session_directory"],
            request.metadata["session_directory"]
        );
        restored.metadata.insert(
            "session_directory".into(),
            r#"{"revision":6,"selection":null}"#.into(),
        );
        assert!(admit(&restored).is_err());
        wire.as_object_mut().unwrap().remove("workspace_evidence");
        assert!(admit(&serde_json::from_value(wire).unwrap()).is_err());
    }

    #[test]
    fn directory_admission_live_retry_refuses_demotion_and_project_changes() {
        use crate::gateway::security::store::{SecurityStore, UserRole};
        use crate::gateway::session_store::types::SessionMetadata;
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path().canonicalize().unwrap();
        crate::projects::mark_git_root(&root);
        let cwd = root.join("sub");
        std::fs::create_dir(&cwd).unwrap();
        let users = SecurityStore::in_memory().unwrap();
        users
            .create_user("u-alice", "Alice", UserRole::Admin)
            .unwrap();
        let row = SessionMetadata {
            owner_user_id: Some("u-alice".into()),
            scope_id: Some("personal:u-alice".into()),
            ..Default::default()
        };
        let mut request = live_request(None);
        request.workspace_override = Some(crate::sandbox::context::ExecWorkspace::Directory(
            cwd.clone(),
        ));
        request
            .metadata
            .insert("caller_role".into(), "operator".into());
        request.metadata.insert(
            crate::gateway::execution_engine::AUTHOR_USER_KEY.into(),
            "u-alice".into(),
        );
        request.metadata.insert(
            crate::projects::DIRECTORY_KEY.into(),
            serde_json::json!({
                "revision": 9, "selection": {"cwd": cwd, "project_root": root}
            })
            .to_string(),
        );
        let retry = |mut next: crate::gateway::execution_engine::RunRequest, loopback| {
            crate::gateway::busy_queue::admit_live_directory(&mut next, Some(&row), loopback, |s| {
                crate::scope::authority::resolve_with(Some(&users), &s)
            })
            .map(|()| next)
        };
        let mut reset = request.clone();
        reset.workspace_override = None;
        reset.metadata.insert(
            crate::projects::DIRECTORY_KEY.into(),
            serde_json::json!({
                "revision": 10, "selection": null
            })
            .to_string(),
        );
        assert!(retry(reset.clone(), false).is_ok());
        let mut first = request.clone();
        first.metadata.insert(
            crate::projects::DIRECTORY_KEY.into(),
            serde_json::to_string(&crate::projects::DirectoryBinding::default()).unwrap(),
        );
        let room = SessionMetadata {
            scope_id: Some("project:room".into()),
            ..Default::default()
        };
        for invalid in [None, Some(&room)] {
            assert!(crate::gateway::busy_queue::admit_live_directory(
                &mut first,
                invalid,
                false,
                |s| { crate::scope::authority::resolve_with(Some(&users), &s) }
            )
            .is_err());
        }
        assert!(retry(first, false).is_ok());
        assert_eq!(
            retry(request.clone(), false).unwrap().workspace_path(),
            Some(cwd.as_path())
        );
        users
            .update_user("u-alice", None, Some(UserRole::Member), None)
            .unwrap();
        assert!(retry(request.clone(), false).is_err());
        assert!(retry(reset, false).is_err());
        assert_eq!(
            retry(request.clone(), true).unwrap().metadata["caller_role"],
            "member"
        );
        users
            .update_user("u-alice", None, Some(UserRole::Admin), None)
            .unwrap();
        assert!(retry(request.clone(), false).is_ok());
        crate::projects::mark_git_root(&cwd);
        assert!(retry(request, false).is_err());
    }

    #[test]
    fn directory_admission_reinjection_checks_the_original_project_and_current_role() {
        use crate::gateway::security::store::{SecurityStore, UserRole};
        use crate::gateway::session_store::types::SessionMetadata;
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path().canonicalize().unwrap();
        crate::projects::mark_git_root(&root);
        let cwd = root.join("sub");
        std::fs::create_dir(&cwd).unwrap();
        let mut request = live_request(None);
        request.workspace_override = Some(crate::sandbox::context::ExecWorkspace::Directory(
            cwd.clone(),
        ));
        request.metadata.insert(
            "session_directory".into(),
            serde_json::json!({
                "revision": 9, "selection": {"cwd": cwd, "project_root": root},
            })
            .to_string(),
        );
        let queued =
            QueuedRunPayload::from_request(&request, crate::gateway::i18n::Locale::En).unwrap();
        let restored = serde_json::from_slice(&serde_json::to_vec(&queued).unwrap()).unwrap();
        let users = SecurityStore::in_memory().unwrap();
        users
            .create_user("u-alice", "Alice", UserRole::Admin)
            .unwrap();
        let replay = |scope: &str| {
            let row = SessionMetadata {
                owner_user_id: Some("u-alice".into()),
                scope_id: Some(scope.into()),
                ..Default::default()
            };
            admit_reinjection(
                |s| crate::scope::authority::resolve_with(Some(&users), &s),
                || false,
                Some(&row),
                &restored,
                &request.session_key,
            )
        };
        let resumed = replay("personal:u-alice").unwrap();
        assert_eq!(resumed.workspace_path(), Some(cwd.as_path()));
        assert_eq!(
            resumed.metadata["session_directory"],
            request.metadata["session_directory"]
        );
        assert!(admit(&restored).is_err());
        assert!(replay("project:room").is_err());
        crate::projects::mark_git_root(&cwd);
        assert!(replay("personal:u-alice").is_err());
        std::fs::rename(&cwd, root.join("moved")).unwrap();
        assert!(replay("personal:u-alice").is_err());
    }

    #[test]
    fn workspace_evidence_queue_decoding_matrix() {
        for (path, evidence, allowed) in [
            (Some("ordinary"), None, true),
            (Some("legacy-\u{fffd}"), None, false),
            (None, Some(serde_json::json!({"kind":"no_workspace"})), true),
            (
                Some("literal-\u{fffd}"),
                Some(serde_json::json!({"kind":"verified","path":"literal-\u{fffd}"})),
                true,
            ),
            (None, Some(serde_json::json!({"kind":"unverified"})), false),
            (None, Some(serde_json::json!({"kind":"future"})), false),
        ] {
            let mut wire = serde_json::to_value(payload("matrix")).unwrap();
            wire["workspace_override"] = serde_json::json!(path);
            if let Some(evidence) = evidence {
                wire["workspace_evidence"] = evidence;
            } else {
                wire.as_object_mut().unwrap().remove("workspace_evidence");
            }
            let queued: QueuedRunPayload = serde_json::from_value(wire).unwrap();
            let request = admit(&queued);
            assert_eq!(request.is_ok(), allowed);
            if let Ok(request) = request {
                assert_eq!(
                    request.workspace_path().and_then(std::path::Path::to_str),
                    path
                );
                assert_eq!(
                    request.metadata.get("caller_role").map(String::as_str),
                    Some("member")
                );
            }
        }
    }

    #[test]
    fn workspace_evidence_queue_refuses_legacy_ambiguity() {
        let mut request = live_request(None);
        request.workspace_override = Some(crate::sandbox::context::ExecWorkspace::Directory(
            "literal-\u{fffd}".into(),
        ));
        let queued =
            QueuedRunPayload::from_request(&request, crate::gateway::i18n::Locale::En).unwrap();
        assert_eq!(
            admit(&queued).unwrap().workspace_path(),
            request.workspace_path()
        );
        let mut wire = serde_json::to_value(&queued).unwrap();
        wire.as_object_mut().unwrap().remove("workspace_evidence");
        let legacy = serde_json::from_value(wire).unwrap();
        assert!(
            matches!(admit(&legacy), Err(crate::gateway::fire_gate::FireStop::Refused(reason)) if reason.contains("workspace"))
        );
    }

    #[test]
    fn owned_worktree_cannot_enter_the_durable_queue() {
        let mut request = live_request(None);
        request.workspace_override =
            Some(crate::sandbox::context::ExecWorkspace::worktree_fixture(
                "/tmp/owned".into(),
                "/tmp/repo".into(),
            ));
        assert!(
            QueuedRunPayload::from_request(&request, crate::gateway::i18n::Locale::En).is_none()
        );
    }

    #[test]
    fn a_public_context_survives_from_request_serde_and_reinjection() {
        let ctx = sms_context();
        let queued = QueuedRunPayload::from_request(
            &live_request(Some(ctx.clone())),
            crate::gateway::i18n::Locale::En,
        )
        .unwrap();
        assert!(matches!(
            queued.telecom_marker,
            PersistedTelecomMarker::Public(_)
        ));
        let wire = serde_json::to_vec(&queued).unwrap();
        let text = String::from_utf8(wire.clone()).unwrap();
        assert!(text.contains("\"telecom_marker\""), "{text}");
        let back: QueuedRunPayload = serde_json::from_slice(&wire).unwrap();
        let request = admit(&back).expect("known marker is admitted");
        assert_eq!(request.telecom_public, Some(ctx));
    }

    #[test]
    fn i18n_delivery_queue_preserves_legacy_and_canonical_stamps() {
        use crate::gateway::i18n::Locale;
        let mut request = live_request(None);
        request.metadata.insert("locale".into(), "zh".into());
        let queued = QueuedRunPayload::from_request(&request, Locale::En).unwrap();
        assert_eq!(queued.locale.as_deref(), Some("zh-Hans"));
        let mut wire = serde_json::to_value(queued).unwrap();
        for (stamp, expected) in [("zh", "zh-Hans"), ("zh-Hans", "zh-Hans"), ("unknown", "en")] {
            wire["locale"] = stamp.into();
            let back: QueuedRunPayload = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(admit(&back).unwrap().metadata["locale"], expected);
        }
        wire.as_object_mut().unwrap().remove("locale");
        let back: QueuedRunPayload = serde_json::from_value(wire).unwrap();
        assert_eq!(admit(&back).unwrap().metadata["locale"], "zh-Hans");
    }

    #[test]
    fn an_ordinary_request_stays_none_and_is_written_explicitly() {
        let queued =
            QueuedRunPayload::from_request(&live_request(None), crate::gateway::i18n::Locale::En)
                .unwrap();
        assert_eq!(queued.telecom_marker, PersistedTelecomMarker::Ordinary);
        assert!(serde_json::to_value(&queued)
            .unwrap()
            .get("handoff")
            .is_none());
        let back: QueuedRunPayload =
            serde_json::from_slice(&serde_json::to_vec(&queued).unwrap()).unwrap();
        assert_eq!(admit(&back).unwrap().telecom_public, None);
    }

    #[test]
    fn a_journal_written_before_the_marker_parses_reports_its_limit_and_stays_legacy() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _g = arm(tmp.path());
        // A record exactly as the previous version wrote it: no marker field.
        let mut value = serde_json::to_value(JournalEntry {
            phase: QueuedPhase::Queued,
            reason: None,
            detail: None,
            payload: payload("old"),
        })
        .unwrap();
        value["payload"]
            .as_object_mut()
            .unwrap()
            .remove("telecom_marker");
        let dir = entry_dir(tmp.path(), "old");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("state.json"), serde_json::to_vec(&value).unwrap()).unwrap();

        let survivor = survivors().pop().expect("legacy record still parses");
        assert_eq!(survivor.telecom_marker, PersistedTelecomMarker::Legacy);
        assert!(survivor.telecom_marker.limitation().is_some());
        assert_eq!(admit(&survivor).unwrap().telecom_public, None);

        // A tombstone rewrite must not launder it into `Ordinary`.
        record_settled("old", SettleReason::Purged);
        let rewritten: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("state.json")).unwrap()).unwrap();
        assert!(
            rewritten["payload"].get("telecom_marker").is_none(),
            "{rewritten}"
        );
    }

    #[test]
    fn an_unknown_or_corrupt_marker_is_refused_never_run_as_ordinary() {
        use crate::gateway::fire_gate::FireStop;
        for raw in [
            serde_json::json!({"version": 99, "state": "public"}),
            serde_json::json!("garbage"),
            serde_json::json!({"version": 1, "state": "public"}),
        ] {
            let mut v = serde_json::to_value(payload("bad")).unwrap();
            v["telecom_marker"] = raw.clone();
            let parsed: QueuedRunPayload = serde_json::from_value(v)
                .expect("a bad marker must not make the record unreadable");
            assert!(
                matches!(admit(&parsed), Err(FireStop::Refused(_))),
                "{raw} must be refused"
            );
        }
    }

    #[test]
    fn the_marker_round_trips_through_the_real_journal_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _g = arm(tmp.path());
        let ctx = sms_context();
        assert!(record_enqueued(
            QueuedRunPayload::from_request(
                &live_request(Some(ctx.clone())),
                crate::gateway::i18n::Locale::En
            )
            .unwrap()
        ));
        let survivor = survivors().pop().unwrap();
        assert_eq!(admit(&survivor).unwrap().telecom_public, Some(ctx));
    }

    /// The marker is written only by `from_request`: no seam may hand-build a
    /// payload (which would default the marker and skip `capture`).
    #[test]
    fn no_seam_builds_a_queued_payload_by_hand() {
        for (name, src) in [
            ("spawn.rs", include_str!("spawn.rs")),
            ("executor.rs", include_str!("../inbound_router/executor.rs")),
        ] {
            let prod = crate::utils::source_scan::production_prefix(src);
            assert!(
                prod.contains("QueuedRunPayload::from_request"),
                "{name} must journal via from_request"
            );
            assert!(
                !prod.contains("QueuedRunPayload {"),
                "{name} must not struct-literal a payload"
            );
        }
    }

    #[test]
    fn survivors_come_back_oldest_first() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _g = arm(tmp.path());
        let mut b = payload("b");
        b.enqueued_at_ms = 20;
        let mut a = payload("a");
        a.enqueued_at_ms = 10;
        assert!(record_enqueued(b));
        assert!(record_enqueued(a));
        let order: Vec<String> = survivors().into_iter().map(|p| p.run_id).collect();
        assert_eq!(order, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn oversized_inline_attachments_are_refused_whole() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _g = arm(tmp.path());
        let mut p = payload("big");
        p.attachments.push(Attachment {
            id: "a1".to_string(),
            mime_type: "application/octet-stream".to_string(),
            filename: None,
            size: None,
            url: None,
            path: None,
            data: Some(vec![0u8; MAX_INLINE_ATTACHMENT_BYTES + 1]),
            is_voice_note: false,
            is_video_note: false,
        });
        assert!(!record_enqueued(p));
        assert!(survivors().is_empty());
    }

    #[test]
    fn settling_an_unknown_run_id_is_a_noop() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _g = arm(tmp.path());
        record_settled("never-journaled", SettleReason::Purged);
        assert!(survivors().is_empty());
    }

    #[test]
    fn path_hostile_run_ids_get_a_safe_directory_name() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _g = arm(tmp.path());
        assert!(record_enqueued(payload("../escape/attempt")));
        assert_eq!(survivors().len(), 1);
        // The hostile spelling must not have escaped the journal root.
        assert!(!tmp.path().join("..").join("escape").exists());
    }

    /// The journal only works if **every** spawn seam writes on enqueue and
    /// **every** terminal arm settles. Pin both halves at the source level
    /// (the runtime tests above can't see the gateway paths): a new spawn
    /// seam or a removed tombstone call must fail here, loudly, at `cargo
    /// test` time rather than silently re-opening the crash-loss window.
    #[test]
    fn every_seam_journals_and_every_terminal_arm_settles() {
        let spawn = include_str!("spawn.rs");
        let executor = include_str!("../inbound_router/executor.rs");
        let lanes = include_str!("mod.rs");
        assert!(
            spawn.contains("record_enqueued"),
            "spawn.rs (Panel/CLI seam) must journal registered tickets"
        );
        assert!(
            executor.contains("record_enqueued"),
            "executor.rs (channel seam) must journal registered tickets"
        );
        for (arm, reason) in [
            ("pub fn mark_admitted", "record_admission"),
            ("pub fn purge", "record_settled"),
            ("pub fn cancel_queued_run", "record_settled"),
        ] {
            let start = lanes.find(arm).unwrap_or_else(|| panic!("{arm} missing"));
            let rest = &lanes[start..];
            let end = rest.find("\npub fn").map(|i| i + 1).unwrap_or(rest.len());
            let body = &rest[..end.min(rest.len())];
            assert!(
                body.contains(reason),
                "{arm} must tombstone the journal ({reason})"
            );
        }
    }

    /// An adapter that records which session each re-delivered run reached.
    struct RecordingAdapter {
        ran: std::sync::Arc<Mutex<Vec<String>>>,
    }

    #[async_trait::async_trait]
    impl crate::gateway::execution_adapter::ExecutionAdapter for RecordingAdapter {
        async fn execute(
            &self,
            request: crate::gateway::execution_engine::RunRequest,
            _agent: std::sync::Arc<crate::gateway::agent_instance::AgentInstance>,
            _emitter: std::sync::Arc<dyn crate::gateway::event_emitter::EventEmitter + Send + Sync>,
        ) -> Result<(), crate::gateway::execution_engine::ExecutionError> {
            self.ran
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(request.session_key.to_key_string());
            Ok(())
        }

        async fn cancel(
            &self,
            run_id: &str,
        ) -> Result<(), crate::gateway::execution_engine::ExecutionError> {
            Err(crate::gateway::execution_engine::ExecutionError::RunNotFound(run_id.to_string()))
        }

        async fn get_status(
            &self,
            _run_id: &str,
        ) -> Option<crate::gateway::execution_engine::RunStatus> {
            None
        }

        async fn active_run_count(&self) -> usize {
            0
        }
    }

    /// A registry holding one agent per id, so `reinject_survivors` gets past
    /// its "agent gone" arm for the sessions under test. The returned dir
    /// must outlive the registry.
    async fn registry_with_agents(
        agent_ids: &[&str],
    ) -> (
        std::sync::Arc<crate::gateway::agent_instance::AgentRegistry>,
        tempfile::TempDir,
    ) {
        use crate::gateway::agent_instance::{AgentInstance, AgentInstanceConfig, AgentRegistry};
        use crate::gateway::session_manager::{SessionManager, SessionManagerConfig};

        let dir = tempfile::tempdir().expect("tempdir");
        let sm = std::sync::Arc::new(
            SessionManager::new(SessionManagerConfig {
                db_path: dir.path().join("sessions.db"),
                ..Default::default()
            })
            .expect("session manager"),
        );
        let registry = std::sync::Arc::new(AgentRegistry::new());
        for agent_id in agent_ids {
            let cfg = AgentInstanceConfig {
                agent_id: (*agent_id).to_string(),
                allowed_users: (*agent_id == "private").then(|| vec!["bob".into()]),
                workspace: dir.path().join("ws"),
                agent_dir: dir.path().join("agents").join(agent_id),
                ..Default::default()
            };
            registry
                .register(AgentInstance::new(cfg, sm.clone()).expect("agent"))
                .await;
        }
        (registry, dir)
    }

    /// `select` decides which survivors THIS call re-delivers; the rest stay
    /// journaled, untouched, for a later call — boot calls twice around the
    /// resume scan. The declined key is compared whole, never by substring.
    #[tokio::test]
    async fn a_deselected_survivor_stays_journaled_while_the_rest_are_re_delivered() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _g = arm(tmp.path());
        let keys = ["bq-sel-a", "bq-sel-b", "bq-sel-c"]
            .map(|a| crate::routing::session_key::SessionKey::main(a).to_key_string());
        for (i, key) in keys.iter().enumerate() {
            let mut p = payload(&format!("sel-{i}"));
            p.lane_key = key.clone();
            p.addressed_session_key = key.clone();
            p.enqueued_at_ms = i as i64 + 1;
            assert!(record_enqueued(p));
        }
        let (registry, _dir) = registry_with_agents(&["bq-sel-a", "bq-sel-b", "bq-sel-c"]).await;
        let ran = std::sync::Arc::new(Mutex::new(Vec::new()));
        let adapter: std::sync::Arc<dyn crate::gateway::execution_adapter::ExecutionAdapter> =
            std::sync::Arc::new(RecordingAdapter { ran: ran.clone() });
        let bus = std::sync::Arc::new(crate::gateway::event_bus::GatewayEventBus::new());
        let held = keys[1].clone();

        let reinjected = reinject_survivors(
            adapter,
            registry,
            bus,
            crate::gateway::busy_queue::BusyQueueConfig::default(),
            &|k| k.to_key_string() != held,
        )
        .await;
        assert_eq!(
            reinjected, 2,
            "the two selected survivors re-entered the lane"
        );

        // The re-delivered pair settles its records from spawned tasks; wait
        // for both tombstones rather than racing them.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while survivors().len() > 1 && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let left: Vec<String> = survivors()
            .into_iter()
            .map(|p| p.addressed_session_key)
            .collect();
        assert_eq!(
            left,
            vec![held.clone()],
            "only the deselected survivor is still journaled"
        );
        let mut ran = ran.lock().unwrap_or_else(|e| e.into_inner()).clone();
        ran.sort();
        assert_eq!(
            ran,
            vec![keys[0].clone(), keys[2].clone()],
            "the selected pair reached the engine; the held one did not"
        );
    }

    #[tokio::test]
    async fn workspace_evidence_queue_settles_ambiguous_survivors_once() {
        let tmp = tempfile::tempdir().unwrap();
        let _guard = arm(tmp.path());
        let session = crate::routing::session_key::SessionKey::main("workspace-queue");
        let key = session.to_key_string();
        let ids = ["workspace-queue-legacy", "workspace-queue-unverified"];
        for (id, evidence) in ids.into_iter().zip([
            None,
            Some(crate::session::events::WorkspaceEvidence::Unverified),
        ]) {
            let mut queued = payload(id);
            queued.lane_key = key.clone();
            queued.addressed_session_key = key.clone();
            queued.workspace_override = Some("legacy-\u{fffd}".into());
            queued.workspace_evidence = evidence;
            assert!(record_enqueued(queued));
        }
        let (registry, _dir) = registry_with_agents(&["workspace-queue"]).await;
        let ran = std::sync::Arc::new(Mutex::new(Vec::new()));
        let adapter: std::sync::Arc<dyn crate::gateway::execution_adapter::ExecutionAdapter> =
            std::sync::Arc::new(RecordingAdapter { ran: ran.clone() });
        let bus = std::sync::Arc::new(crate::gateway::event_bus::GatewayEventBus::new());
        // Other writers can enqueue into the process-wide journal while this test holds TEST_LOCK.
        let select = |candidate: &crate::routing::session_key::SessionKey| candidate == &session;
        assert_eq!(
            reinject_survivors(
                adapter.clone(),
                registry.clone(),
                bus.clone(),
                Default::default(),
                &select
            )
            .await,
            0
        );
        let first: Vec<_> = ids
            .into_iter()
            .map(|id| {
                let bytes = std::fs::read(entry_dir(tmp.path(), id).join("state.json")).unwrap();
                let entry: JournalEntry = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(entry.reason, Some(SettleReason::AuthorityRefused));
                assert!(entry.detail.unwrap().contains("workspace"));
                bytes
            })
            .collect();
        assert!(!survivors().iter().any(|p| ids.contains(&p.run_id.as_str())));
        assert_eq!(
            reinject_survivors(adapter, registry, bus, Default::default(), &select).await,
            0
        );
        for (id, before) in ids.into_iter().zip(first) {
            assert_eq!(
                std::fs::read(entry_dir(tmp.path(), id).join("state.json")).unwrap(),
                before
            );
        }
        assert!(ran.lock().unwrap().is_empty());
    }

    #[test]
    fn workspace_evidence_queue_keeps_native_invalid_paths_in_process() {
        let mut request = live_request(None);
        #[cfg(windows)]
        let path = {
            use std::os::windows::ffi::OsStringExt;
            std::ffi::OsString::from_wide(&[0xd800])
        };
        #[cfg(unix)]
        let path = {
            use std::os::unix::ffi::OsStringExt;
            std::ffi::OsString::from_vec(vec![0xff])
        };
        request.workspace_override = Some(crate::sandbox::context::ExecWorkspace::Directory(
            path.into(),
        ));
        assert!(
            QueuedRunPayload::from_request(&request, crate::gateway::i18n::Locale::En).is_none()
        );
        assert!(request.workspace_path().unwrap().to_str().is_none());
    }

    /// Admits like the engine does — `mark_admitted` under the request's own
    /// key string — and then keeps the run going, so the only way the journal
    /// record can close is admission.
    #[derive(Default)]
    struct AdmittingAdapter {
        admitted: Mutex<Vec<(String, String, Option<AdmittedTurn>)>>,
        busy_once: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        reject_before_admission: bool,
        roles: Mutex<Vec<Option<String>>>,
    }

    #[async_trait::async_trait]
    impl crate::gateway::execution_adapter::ExecutionAdapter for AdmittingAdapter {
        async fn execute(
            &self,
            request: crate::gateway::execution_engine::RunRequest,
            agent: std::sync::Arc<crate::gateway::agent_instance::AgentInstance>,
            emitter: std::sync::Arc<dyn crate::gateway::event_emitter::EventEmitter + Send + Sync>,
        ) -> Result<(), crate::gateway::execution_engine::ExecutionError> {
            self.roles
                .lock()
                .unwrap()
                .push(request.metadata.get("caller_role").cloned());
            if let Some(change) = self.busy_once.lock().unwrap().take() {
                change();
                crate::gateway::busy_queue::notify_slot_free(&request.session_key.to_key_string());
                return Err(crate::gateway::execution_engine::ExecutionError::AgentBusy(
                    agent.id().into(),
                ));
            }
            if self.reject_before_admission {
                use crate::gateway::{
                    event_emitter::StreamEvent, execution_engine::ExecutionError,
                };
                emitter
                    .emit(StreamEvent::RunError {
                        run_id: request.run_id,
                        seq: emitter.next_seq(),
                        error: "cancelled".into(),
                        receipt: Default::default(),
                        error_code: Some("CANCELLED".into()),
                        session_key: Some(request.session_key.to_key_string()),
                    })
                    .await
                    .unwrap();
                return Err(ExecutionError::Cancelled);
            }
            crate::gateway::handoff::check_registered_turn(
                &request.session_key,
                &request.run_id,
                &agent,
            )
            .await?;
            let turn = AdmittedTurn::capture(&request.run_id, &request.session_key);
            self.admitted.lock().unwrap().push((
                request.run_id.clone(),
                agent.id().to_owned(),
                turn,
            ));
            crate::gateway::busy_queue::mark_admitted(
                &request.session_key.to_key_string(),
                &request.run_id,
            )
            .unwrap();
            std::future::pending::<()>().await;
            Ok(())
        }

        async fn cancel(
            &self,
            run_id: &str,
        ) -> Result<(), crate::gateway::execution_engine::ExecutionError> {
            Err(crate::gateway::execution_engine::ExecutionError::RunNotFound(run_id.to_string()))
        }

        async fn get_status(
            &self,
            _run_id: &str,
        ) -> Option<crate::gateway::execution_engine::RunStatus> {
            None
        }

        async fn active_run_count(&self) -> usize {
            0
        }
    }

    async fn wait_for_admission() {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !survivors().is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn desktop_turns(
        registry: &std::sync::Arc<crate::gateway::agent_instance::AgentRegistry>,
    ) -> (AdmittedTurn, AdmittedTurn) {
        use crate::gateway::{
            caller_identity::with_verified_caller_identity, handoff::HandoffService,
            router::DesktopChat,
        };
        use aleph_protocol::chat_handoff::SwitchAgent;

        let sessions = registry.get("second").await.unwrap().session_store();
        let service = HandoffService::new(sessions.clone(), registry.clone(), Default::default());
        with_verified_caller_identity(
            Some("member".into()),
            Some("alice".into()),
            true,
            None,
            Some("alice".into()),
            async {
                let key = sessions
                    .create_desktop_chat(DesktopChat::new("main").unwrap())
                    .await
                    .unwrap();
                let original = service.admit_turn(&key, None).await.unwrap();
                sessions
                    .switch_chat_agent(&SwitchAgent {
                        session_key: key.to_key_string(),
                        agent_id: "second".into(),
                        expected_revision: 0,
                        request_id: "queued-switch".into(),
                    })
                    .await
                    .unwrap();
                (original, service.admit_turn(&key, Some(1)).await.unwrap())
            },
        )
        .await
    }

    fn desktop_record(turn: &AdmittedTurn, run_id: &str) -> QueuedRunPayload {
        let mut saved = payload(run_id);
        saved.addressed_session_key = turn.chat_key.to_key_string();
        saved.lane_key = saved.addressed_session_key.clone();
        saved.handoff = Some(turn.run_handoff());
        saved
    }

    #[tokio::test]
    async fn desktop_unclaimed_journal_blocks_snapshot_and_switch_until_settlement() {
        use crate::gateway::{
            btw, busy_queue,
            caller_identity::with_verified_caller_identity,
            handoff::{HandoffError, HandoffFixture},
        };
        use aleph_protocol::chat_handoff::{SwitchAgent, SwitchBlock};

        let tmp = tempfile::tempdir().unwrap();
        let _guard = arm(tmp.path());
        let (fixture, turn) = HandoffFixture::switched().await;
        fixture.agents.remove("second").await;
        let main = turn.chat_key.to_key_string();
        let side = btw::side_key_for(&turn.chat_key).to_key_string();
        let change = SwitchAgent {
            session_key: main.clone(),
            agent_id: "main".into(),
            request_id: "after-restart".into(),
            expected_revision: 1,
        };
        with_verified_caller_identity(
            Some("member".into()),
            Some("alice".into()),
            true,
            None,
            Some("alice".into()),
            async {
                let service = fixture.service();
                for (id, lane) in [("orphan-main", &main), ("orphan-side", &side)] {
                    let mut saved = desktop_record(&turn, id);
                    saved.lane_key = lane.clone();
                    if lane == &side {
                        saved
                            .metadata
                            .insert(btw::BTW_METADATA_KEY.into(), "1".into());
                    }
                    assert!(record_enqueued(saved));
                    init(tmp.path().to_owned());
                    assert!(busy_queue::pending_for(lane).is_empty());
                    assert_eq!(
                        service.snapshot(&turn.chat_key).await.unwrap().blocked,
                        Some(SwitchBlock::Queue)
                    );
                    assert_eq!(
                        service.switch_agent(change.clone()).await,
                        Err(HandoffError::Blocked(SwitchBlock::Queue))
                    );
                    busy_queue::purge(&main);
                    assert_eq!(read_reason(tmp.path(), id), Some(SettleReason::Purged));
                    assert_eq!(
                        service.snapshot(&turn.chat_key).await.unwrap().blocked,
                        None
                    );
                }
                assert_eq!(service.switch_agent(change).await.unwrap().revision, 2);
            },
        )
        .await;
    }

    #[tokio::test]
    async fn desktop_reinjection_after_clear_discards_unclaimed_and_side_messages() {
        use crate::gateway::{
            btw, busy_queue, event_bus::GatewayEventBus, execution_adapter::ExecutionAdapter,
            execution_engine::ExecutionEngine,
        };
        use std::sync::Arc;

        struct NoTools;
        impl crate::executor::ToolRegistry for NoTools {
            fn get_tool(&self, _: &str) -> Option<&crate::tool_metadata::UnifiedTool> {
                None
            }
            fn execute_tool(
                &self,
                _: &str,
                _: serde_json::Value,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = crate::error::Result<serde_json::Value>>
                        + Send
                        + '_,
                >,
            > {
                unreachable!()
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let _guard = arm(tmp.path());
        let (registry, _dir) = registry_with_agents(&["second"]).await;
        let (_, turn) = desktop_turns(&registry).await;
        let main = turn.chat_key.to_key_string();
        let side = btw::side_key_for(&turn.chat_key).to_key_string();
        let ticket = busy_queue::register(&side, 4, "live-side").unwrap();
        let mut saved = desktop_record(&turn, "unclaimed-side");
        saved.lane_key = side;
        saved
            .metadata
            .insert(btw::BTW_METADATA_KEY.into(), "1".into());
        assert!(record_enqueued(saved));
        assert!(record_enqueued(desktop_record(&turn, "unclaimed-main")));
        let engine = ExecutionEngine::new(
            Default::default(),
            Arc::new(crate::thinker::SingleProviderRegistry::new(
                crate::providers::create_mock_provider(),
            )),
            Arc::new(NoTools),
        );
        let permit = engine.lock_session_for_clear(&main).await.unwrap();
        let sessions = registry.get("second").await.unwrap().session_store();
        sessions.reset_session(&turn.chat_key).await.unwrap();
        drop(permit);
        for id in ["unclaimed-main", "unclaimed-side"] {
            assert_eq!(read_reason(tmp.path(), id), Some(SettleReason::Purged));
        }
        assert!(ticket.is_cancelled());
        assert!(record_enqueued(desktop_record(&turn, "after-clear")));
        let adapter = Arc::new(AdmittingAdapter::default());
        assert_eq!(
            reinject_survivors(
                adapter.clone(),
                registry,
                Arc::new(GatewayEventBus::new()),
                Default::default(),
                &|_| true
            )
            .await,
            1
        );
        wait_for_admission().await;
        assert_eq!(adapter.admitted.lock().unwrap()[0].0, "after-clear");
    }

    #[tokio::test]
    async fn desktop_reinjection_cannot_execute_again_during_admission_settlement() {
        use crate::gateway::{busy_queue, event_bus::GatewayEventBus};
        use std::sync::{Arc, Barrier};

        let tmp = tempfile::tempdir().unwrap();
        let _guard = arm(tmp.path());
        let (registry, _dir) = registry_with_agents(&["second"]).await;
        let (_, turn) = desktop_turns(&registry).await;
        let main = turn.chat_key.to_key_string();
        let side = crate::gateway::btw::side_key_for(&turn.chat_key).to_key_string();
        for (lane, id) in [(&main, "admitting"), (&side, "admitting-side")] {
            let live = busy_queue::register(lane, 1, id).unwrap();
            let mut saved = desktop_record(&turn, id);
            saved.lane_key = lane.clone();
            assert!(record_enqueued(saved));
            let barrier = Arc::new(Barrier::new(2));
            let closing = barrier.clone();
            let key = lane.clone();
            let journal = tmp.path().to_owned();
            let worker = std::thread::spawn(move || {
                let _guard = arm(&journal);
                busy_queue::mark_admitted_with(&key, id, |id, reason| {
                    closing.wait();
                    closing.wait();
                    record_settled(id, reason);
                })
                .unwrap();
            });
            barrier.wait();
            let adapter = Arc::new(AdmittingAdapter::default());
            let count = reinject_survivors(
                adapter.clone(),
                registry.clone(),
                Arc::new(GatewayEventBus::new()),
                Default::default(),
                &|_| true,
            )
            .await;
            let pending = busy_queue::pending_for(lane);
            let next = busy_queue::register(lane, 1, "next");
            let cancelled = busy_queue::cancel_queued_run(id);
            let dropped = busy_queue::purge(&main) + busy_queue::purge(&side);
            barrier.wait();
            worker.join().unwrap();
            assert!(!cancelled);
            assert!(!live.is_cancelled());
            assert!(pending.is_empty());
            assert!(next.unwrap().is_cancelled());
            assert_eq!(dropped, 1);
            assert_eq!(count, 0);
            assert_eq!(read_reason(tmp.path(), id), Some(SettleReason::Admitted));
            assert!(adapter.admitted.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn desktop_reinjection_never_replays_an_engine_reported_rejection() {
        use crate::gateway::{btw, event_bus::GatewayEventBus, events::GatewayEventFrame};
        use std::sync::Arc;

        let tmp = tempfile::tempdir().unwrap();
        let _guard = arm(tmp.path());
        let (registry, _dir) = registry_with_agents(&["second"]).await;
        let (_, turn) = desktop_turns(&registry).await;
        let mut saved = desktop_record(&turn, "rejected");
        saved.lane_key = btw::side_key_for(&turn.chat_key).to_key_string();
        saved
            .metadata
            .insert(btw::BTW_METADATA_KEY.into(), "1".into());
        assert!(record_enqueued(saved));
        let bus = Arc::new(GatewayEventBus::new());
        let mut frames = bus.subscribe_typed();
        let rejected = Arc::new(AdmittingAdapter {
            reject_before_admission: true,
            ..Default::default()
        });
        assert_eq!(
            reinject_survivors(
                rejected,
                registry.clone(),
                bus.clone(),
                Default::default(),
                &|_| true
            )
            .await,
            1
        );
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), frames.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(frame, GatewayEventFrame::RunError { run_id, session_key: Some(key), .. }
            if run_id == "rejected" && key == turn.chat_key.to_key_string())
        );
        wait_for_admission().await;
        let retry = Arc::new(AdmittingAdapter::default());
        assert_eq!(
            reinject_survivors(retry.clone(), registry, bus, Default::default(), &|_| true).await,
            0
        );
        assert!(retry.admitted.lock().unwrap().is_empty());
        assert!(frames.try_recv().is_err());
    }

    #[tokio::test]
    async fn desktop_reinjection_rechecks_role_and_refusal_after_busy() {
        use crate::gateway::{
            busy_queue,
            event_bus::GatewayEventBus,
            events::GatewayEventFrame,
            security::store::{SecurityStore, UserRole, UserStatus},
        };
        use std::sync::Arc;

        let tmp = tempfile::tempdir().unwrap();
        let _guard = arm(tmp.path());
        let (registry, _dir) = registry_with_agents(&["second"]).await;
        let (_, turn) = desktop_turns(&registry).await;
        for (id, status, reason) in [
            ("demoted", None, None),
            ("unknown", None, None),
            ("cancelled", None, Some(SettleReason::Cancelled)),
            ("purged", None, Some(SettleReason::Purged)),
            ("purge-unknown", None, Some(SettleReason::Purged)),
            (
                "purge-refused",
                Some(UserStatus::Deactivated),
                Some(SettleReason::AuthorityRefused),
            ),
            (
                "disabled",
                Some(UserStatus::Deactivated),
                Some(SettleReason::AuthorityRefused),
            ),
        ] {
            let users = Arc::new(SecurityStore::in_memory().unwrap());
            users
                .create_user("alice", "Alice", UserRole::Admin)
                .unwrap();
            let mut saved = desktop_record(&turn, id);
            saved
                .metadata
                .insert("caller_role".into(), "operator".into());
            assert!(record_enqueued(saved));
            let adapter = Arc::new(AdmittingAdapter::default());
            let bus = Arc::new(GatewayEventBus::new());
            let mut frames = bus.subscribe_typed();
            let offline = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let unavailable = offline.clone();
            let admin = users.clone();
            let lane = turn.chat_key.to_key_string();
            let key = lane.clone();
            *adapter.busy_once.lock().unwrap() = Some(Box::new(move || {
                if matches!(id, "purge-unknown" | "purge-refused") {
                    PURGE_ON_STOP.set(Some(key));
                }
                unavailable.store(
                    matches!(id, "unknown" | "cancelled" | "purged" | "purge-unknown"),
                    std::sync::atomic::Ordering::SeqCst,
                );
                admin
                    .update_user("alice", None, Some(UserRole::Member), status)
                    .unwrap();
            }));
            assert_eq!(
                reinject_survivors_with(
                    adapter.clone(),
                    registry.clone(),
                    bus,
                    Default::default(),
                    &|_| true,
                    move |s| {
                        if offline.load(std::sync::atomic::Ordering::SeqCst) {
                            match id {
                                "cancelled" => assert!(busy_queue::cancel_queued_run(id)),
                                "purged" => assert_eq!(busy_queue::purge(&lane), 1),
                                _ => {}
                            }
                            return crate::scope::authority::FireAuthority::Unknown(
                                "offline".into(),
                            );
                        }
                        crate::scope::authority::resolve_with(Some(&users), &s)
                    }
                )
                .await,
                1
            );
            let key = turn.chat_key.to_key_string();
            let queued = tokio::time::timeout(std::time::Duration::from_secs(5), frames.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(
                matches!(queued, GatewayEventFrame::RunQueued {run_id, session_key, ..} if run_id == id && session_key == key)
            );
            if id != "demoted" {
                let receipt =
                    tokio::time::timeout(std::time::Duration::from_secs(5), frames.recv())
                        .await
                        .unwrap()
                        .unwrap();
                assert!(PURGE_ON_STOP.take().is_none());
                assert_eq!(read_reason(tmp.path(), id), reason, "{id}");
                let expected = match reason {
                    Some(SettleReason::Cancelled | SettleReason::Purged) => "CANCELLED",
                    _ => "FAILED",
                };
                assert!(
                    matches!(receipt, GatewayEventFrame::RunError {run_id, session_key: Some(session), error_code: Some(code), ..} if run_id == id && session == key && code == expected)
                );
            }
            if id == "unknown" {
                assert!(queued_id(id));
                record_settled(id, SettleReason::Cancelled);
            }
            wait_for_admission().await;
            assert!(frames.try_recv().is_err());
            let roles = adapter.roles.lock().unwrap();
            if id == "demoted" {
                assert_eq!(*roles, vec![Some("operator".into()), Some("member".into())]);
            } else {
                assert_eq!(*roles, vec![Some("operator".into())]);
                assert!(adapter.admitted.lock().unwrap().is_empty());
            }
        }
    }

    fn read_reason(root: &std::path::Path, run_id: &str) -> Option<SettleReason> {
        let bytes = std::fs::read(entry_dir(root, run_id).join("state.json")).unwrap();
        serde_json::from_slice::<JournalEntry>(&bytes)
            .unwrap()
            .reason
    }

    #[tokio::test]
    async fn desktop_reinjection_forbidden_only_settles_a_confirmed_refusal() {
        use crate::gateway::{
            event_bus::GatewayEventBus,
            router::DesktopChat,
            security::store::{SecurityStore, UserRole, UserStatus},
        };
        use crate::scope::{with_scope, ScopeAttribution};
        use std::sync::Arc;

        let tmp = tempfile::tempdir().unwrap();
        let _guard = arm(tmp.path());
        let (registry, _dir) = registry_with_agents(&["private"]).await;
        let sessions = registry.get("private").await.unwrap().session_store();
        let users = Arc::new(SecurityStore::in_memory().unwrap());
        for owner in ["active", "disabled", "unknown"] {
            users.create_user(owner, owner, UserRole::Member).unwrap();
            let key = with_scope(Some(ScopeAttribution::personal(owner)), async {
                sessions
                    .create_desktop_chat(DesktopChat::new("private").unwrap())
                    .await
            })
            .await
            .unwrap();
            let mut saved = payload(owner);
            saved.addressed_session_key = key.to_key_string();
            saved.lane_key = saved.addressed_session_key.clone();
            assert!(record_enqueued(saved));
        }
        users
            .update_user("disabled", None, None, Some(UserStatus::Deactivated))
            .unwrap();
        let adapter = Arc::new(AdmittingAdapter::default());
        assert_eq!(
            reinject_survivors_with(
                adapter.clone(),
                registry,
                Arc::new(GatewayEventBus::new()),
                Default::default(),
                &|_| true,
                move |s| {
                    if s.owner == Some("unknown") {
                        return crate::scope::authority::FireAuthority::Unknown("offline".into());
                    }
                    crate::scope::authority::resolve_with(Some(&users), &s)
                }
            )
            .await,
            0
        );
        assert_eq!(
            read_reason(tmp.path(), "disabled"),
            Some(SettleReason::AuthorityRefused)
        );
        assert_eq!(read_reason(tmp.path(), "active"), None);
        assert_eq!(read_reason(tmp.path(), "unknown"), None);
        assert!(adapter.admitted.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn desktop_reinjection_keeps_the_admitted_agent_and_run_across_spawn() {
        use crate::gateway::{event_bus::GatewayEventBus, i18n::Locale};
        use std::sync::Arc;

        let tmp = tempfile::tempdir().unwrap();
        let _guard = arm(tmp.path());
        let (registry, _dir) = registry_with_agents(&["second"]).await;
        let (_, switched) = desktop_turns(&registry).await;
        let mut request = live_request(None);
        request.session_key = switched.chat_key.clone();
        request.run_id = "queued-desktop".into();
        request.metadata.insert("agent_id".into(), "main".into());
        let mut previous = switched.clone();
        previous.seed_turn_id = Some(uuid::Uuid::new_v4());
        let saved = AdmittedTurn::scope(Some(previous), request.run_id.clone(), async {
            QueuedRunPayload::from_request(&request, Locale::En).unwrap()
        })
        .await;
        assert!(record_enqueued(saved));
        let adapter = Arc::new(AdmittingAdapter::default());
        let bus = Arc::new(GatewayEventBus::new());
        let replay = || {
            reinject_survivors(
                adapter.clone(),
                registry.clone(),
                bus.clone(),
                Default::default(),
                &|_| true,
            )
        };
        let live = crate::gateway::busy_queue::register_run(
            &request.session_key,
            &request.metadata,
            4,
            &request.run_id,
        )
        .unwrap();
        assert_eq!(
            replay().await,
            0,
            "a delayed pass must not duplicate a live ticket"
        );
        drop(live);
        assert_eq!(replay().await, 1);
        wait_for_admission().await;
        assert_eq!(
            *adapter.admitted.lock().unwrap(),
            vec![(
                request.run_id.clone(),
                "second".into(),
                Some(switched.clone())
            )]
        );
        assert_eq!(
            replay().await,
            0,
            "admission closes the journal before completion"
        );
    }

    #[tokio::test]
    async fn desktop_reinjection_respects_cancellation_after_scanning_legacy_records() {
        use crate::gateway::{event_bus::GatewayEventBus, router::DesktopChat};
        use crate::scope::{with_scope, ScopeAttribution};
        use std::sync::Arc;

        let tmp = tempfile::tempdir().unwrap();
        let _guard = arm(tmp.path());
        let (registry, _dir) = registry_with_agents(&["main"]).await;
        let sessions = registry.get("main").await.unwrap().session_store();
        let key = with_scope(Some(ScopeAttribution::personal("alice")), async {
            sessions
                .create_desktop_chat(DesktopChat::new("main").unwrap())
                .await
                .unwrap()
        })
        .await;
        for id in ["cancelled", "kept"] {
            let mut legacy = payload(id);
            legacy.addressed_session_key = key.to_key_string();
            legacy.lane_key = key.to_key_string();
            assert!(record_enqueued(legacy));
        }
        let adapter = Arc::new(AdmittingAdapter::default());
        let bus = Arc::new(GatewayEventBus::new());
        let count = reinject_survivors(adapter.clone(), registry, bus, Default::default(), &|_| {
            record_settled("cancelled", SettleReason::Cancelled);
            true
        })
        .await;
        assert_eq!(count, 1);
        wait_for_admission().await;
        let admitted = adapter.admitted.lock().unwrap();
        assert_eq!(admitted.len(), 1);
        let (run, agent, turn) = &admitted[0];
        assert_eq!(run, "kept");
        assert_eq!(agent, "main");
        assert_eq!(turn.as_ref().unwrap().binding.revision, 0);
    }

    #[tokio::test]
    async fn desktop_reinjection_leaves_stale_and_unproven_switched_jobs_queued() {
        use crate::gateway::{event_bus::GatewayEventBus, i18n::Locale};
        use std::sync::Arc;

        let tmp = tempfile::tempdir().unwrap();
        let _guard = arm(tmp.path());
        let (registry, _dir) = registry_with_agents(&["main", "second"]).await;
        let (original, switched) = desktop_turns(&registry).await;
        let mut request = live_request(None);
        request.session_key = original.chat_key.clone();
        request.run_id = "queued-stale".into();
        let snapshot = || QueuedRunPayload::from_request(&request, Locale::En);
        assert!(
            AdmittedTurn::scope(Some(switched), "other-run".into(), async { snapshot() })
                .await
                .is_none()
        );
        let stale = AdmittedTurn::scope(Some(original), request.run_id.clone(), async {
            snapshot().unwrap()
        })
        .await;
        let mut legacy = payload("legacy-desktop");
        legacy.lane_key = request.session_key.to_key_string();
        legacy.addressed_session_key = legacy.lane_key.clone();
        legacy.metadata.insert("agent_id".into(), "second".into());
        legacy.metadata.insert("revision".into(), "1".into());
        assert!(record_enqueued(legacy));
        assert!(record_enqueued(stale));
        let adapter = Arc::new(AdmittingAdapter::default());
        let bus = Arc::new(GatewayEventBus::new());
        assert_eq!(
            reinject_survivors(adapter.clone(), registry, bus, Default::default(), &|_| {
                true
            })
            .await,
            0
        );
        assert_eq!(
            survivors().len(),
            2,
            "unverified jobs must remain recoverable"
        );
        assert!(adapter.admitted.lock().unwrap().is_empty());
    }

    /// A record journaled before per-peer DMs had one key carries the retired
    /// `agent:a:dm:p` spelling as its lane. The engine admits under the
    /// canonical `peer:` key, so the re-delivered ticket must sit in that lane:
    /// otherwise admission finds no ticket, never closes the record, and a
    /// second crash mid-run re-delivers a message that already ran.
    #[tokio::test]
    async fn a_survivor_journaled_under_the_dm_alias_is_closed_by_admission() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _g = arm(tmp.path());
        let mut p = payload("alias-run");
        p.lane_key = "agent:bq-alias:dm:old-peer".to_string();
        p.addressed_session_key = "agent:bq-alias:dm:old-peer".to_string();
        assert!(record_enqueued(p));
        let (registry, _dir) = registry_with_agents(&["bq-alias"]).await;
        let bus = std::sync::Arc::new(crate::gateway::event_bus::GatewayEventBus::new());

        let reinjected = reinject_survivors(
            std::sync::Arc::new(AdmittingAdapter::default()),
            registry,
            bus,
            crate::gateway::busy_queue::BusyQueueConfig::default(),
            &|_| true,
        )
        .await;
        assert_eq!(reinjected, 1);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !survivors().is_empty() && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            survivors().is_empty(),
            "admission under the canonical key closes the record while the run is still going"
        );
    }
}
