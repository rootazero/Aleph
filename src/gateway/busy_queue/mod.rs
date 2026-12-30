//! Per-session FIFO wait lane for busy-input message delivery.
//!
//! # Why this exists
//!
//! When a message arrives while its session's loop is busy and mid-loop
//! steering cannot deliver it (cross-session busy, steering burst at cap,
//! `Queue` / `Interrupt` busy-input modes), the inbound executor used to retry
//! with a fixed exponential back-off capped at 6 attempts (~76 s total) and
//! then **drop the message** with an error reply. Long autonomous runs
//! routinely outlive that window, so a message sent to a busy agent was
//! silently lost minutes before the agent went idle. Worse, each waiting
//! message slept on its own back-off schedule, so two queued messages could
//! wake out of order and deliver inverted.
//!
//! All four reference harnesses keep a real FIFO lane instead (openclaw
//! `followup` queue, hermes `queue` mode, Pi `followUpQueue`, `OpenSquilla`
//! per-session pending queue with overflow policy). This module is Aleph's
//! equivalent: every message joins its session's FIFO lane up front (before its
//! first delivery attempt, so a newcomer can never jump ahead of waiting
//! siblings); only the front ticket attempts delivery while the rest park on a
//! wake signal behind it, so bursts deliver in arrival order. Overflow is
//! `REJECT_NEWEST` (`OpenSquilla` parity): past the configured cap new messages
//! are refused up front — the sender is told immediately instead of waiting
//! half an hour to fail.
//!
//! # Why it lives at the gateway level, not under `inbound_router`
//!
//! The lane has three stakeholders: the inbound router (channel messages), the
//! `aleph-server` RPC handlers (Panel / CLI `agent.run` + `chat.send`), and the
//! execution engine (which *signals* the lane when a session's run slot frees).
//! Keeping the lane under `inbound_router` would have made the Panel path
//! depend on the channel router (P1). Delivery ordering is a gateway-wide I/O
//! concern, so it lives beside the other gateway I/O seams.
//!
//! # The lane holds *waiting* messages only
//!
//! A ticket leaves the lane the moment its message stops waiting — which is
//! when the engine **admits** it ([`mark_admitted`], called from
//! `SessionRunRegistry::try_claim`), not when the resulting run finishes.
//! `deliver_with_ticket` holds its guard across the whole `attempt()`, and
//! `attempt()` is the entire agent run; keeping the ticket enqueued for that
//! long made every follow-up park behind the very run it wanted to change, so
//! the `Steer` and `Interrupt` busy-input modes could never reach the engine.
//! See [`mark_admitted`] for the full failure shape.
//!
//! # Wake model (codex `watch::Sender<InputQueueActivity>` parity)
//!
//! Waiters do **not** poll. They park on a per-session [`tokio::sync::Notify`]
//! that fires when:
//! * the engine releases the session's run slot
//!   ([`crate::gateway::execution_engine`]'s `SessionRunRegistry::release`
//!   calls [`notify_slot_free`]) — the authoritative "you may try now" edge;
//! * the engine admits a queued run ([`mark_admitted`]) — the symmetric
//!   "the lane just got shorter" edge;
//! * a ticket leaves the lane ([`TicketGuard`]'s `Drop`), promoting the next;
//!   or
//! * the session's live loop drains its steering burst
//!   ([`notify_burst_drained`], fired when an assistant turn lands in the
//!   session log) — the edge for a waiter that is **not** waiting for the run
//!   slot at all. A steer refused because the burst is at
//!   `max_pending_steering` needs its target to keep running; what it waits for
//!   is the loop answering, and only [`mark_awaiting_burst_drain`] tickets
//!   receive this one.
//!
//! A bounded fallback tick (`wake_fallback_secs`) still runs, so a missed
//! signal degrades to a slightly later delivery rather than a wedged lane.
//!
//! # R10 compliance
//!
//! Pure scaffolding — mechanical arrival-order bookkeeping. No routing, intent,
//! or completion judgement; the engine's per-session `SessionRunRegistry` gate
//! stays the single authority on whether a run may start. A missing or stale
//! ticket fails open (delivery is attempted), never closed.

mod config;
pub(crate) mod deliver;
/// Crash durability sidecar (journal + tombstones + boot survivors).
/// The journal records admission before the engine may execute the queued request.
pub mod durable;
pub mod recovery;
mod spawn;

pub use config::BusyQueueConfig;
pub use deliver::{deliver_with_ticket, run_queued_reporter, DeliveryOutcome};
pub use durable::{QueuedRunPayload, SettleReason};
pub(crate) use spawn::paired_shell_owners_for_run;
#[cfg(all(test, any(unix, windows)))]
pub(crate) use spawn::with_paired_shell_worker_fixture;
pub use spawn::{
    spawn_panel_draft, spawn_panel_queued_run, spawn_queued_chat_run, spawn_queued_run,
    PanelShellOwners,
};

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use tokio::sync::Notify;

use crate::sync_primitives::Mutex;

/// One waiting message.
struct Ticket {
    /// Arrival-order id, unique process-wide.
    id: u64,
    /// Whether admission requires a durable transition before the gate can run it.
    journaled: bool,
    /// The run this message would become. Lets an explicit stop reach a
    /// message that is still queued — such a run is not in the engine's
    /// `active_runs` yet, so `ExecutionEngine::cancel` cannot see it and the
    /// user would face an unstoppable pending bubble.
    run_id: String,
    /// When this message joined the lane, on the monotonic clock.
    ///
    /// Read back by [`waiting_since`] so the admission gate can answer
    /// "was the run I am about to cancel already running when I got here?".
    /// Wall time would do for a log line but not for a decision: the
    /// comparison is against another in-process instant, and a clock step
    /// would silently flip the answer.
    enqueued_at: Instant,
    /// Set by [`purge`] / [`cancel_queued_run`]: this waiter should abandon
    /// its message.
    cancelled: bool,
    /// Set by [`mark_awaiting_burst_drain`]: this waiter's message was refused
    /// mid-loop steering because the running loop's un-consumed steering burst
    /// is at `max_pending_steering`, so what it is waiting for is the *burst*
    /// draining, not the run *slot* freeing. [`notify_burst_drained`] fires
    /// only for lanes that hold at least one such ticket, so an assistant turn
    /// does not change the retry cadence of ordinary `Queue`-mode waiters —
    /// they still wait for the slot, which is the only thing that can help
    /// them.
    ///
    /// Sticky for the ticket's lifetime: a later attempt deferred for some
    /// other reason keeps the flag, costing at most one extra delivery attempt
    /// per assistant turn. Cheaper than tracking why each attempt failed, and
    /// wrong only in the harmless direction (a wake the waiter re-checks).
    awaiting_burst_drain: bool,
    panel_draft: Option<PanelDraft>,
}

struct PanelDraft {
    workspace: crate::session::events::WorkspaceEvidence,
    issuer: String,
    message: String,
    attachments: Vec<crate::gateway::channel::Attachment>,
    command: bool,
}

pub const PANEL_ATTACHMENT_LIMIT: usize = 10;
const PANEL_ATTACHMENT_BYTES: usize = 512 * 1024;

fn panel_attachments_fit<'a>(
    attachments: impl ExactSizeIterator<Item = &'a crate::gateway::channel::Attachment>,
) -> bool {
    attachments.len() <= PANEL_ATTACHMENT_LIMIT
        && attachments
            .map(|file| file.data.as_ref().map_or(0, Vec::len))
            .sum::<usize>()
            <= PANEL_ATTACHMENT_BYTES
}

/// One session's wait lane: arrival-ordered tickets plus the wake handle every
/// waiter on this session parks on.
#[derive(Default)]
struct Lane {
    // Recoveries stay available after the last worker exits.
    recovery: recovery::RecoveryStore,
    // The configured waiting-item limit also bounds unclaimed Panel drafts.
    panel_capacity: usize,
    /// Tickets in arrival order; the front one may attempt delivery.
    tickets: VecDeque<Ticket>,
    // Block delayed recovery scans while the ticket's journal decision is pending.
    settling: HashSet<String>,
    /// Fires on slot-free, on ticket departure, and on cancellation. Shared by
    /// every waiter on this session so one signal wakes all of them (each
    /// re-checks its own state, so only the front proceeds).
    wake: Arc<Notify>,
    /// How many steering-burst drains this session has seen, counted by
    /// [`notify_burst_drained`] whether or not any ticket was marked at the
    /// time.
    ///
    /// The wake above is edge-triggered, and an edge is exactly what the
    /// check-then-mark window loses: a drain that commits between
    /// `try_inject_steering`'s read and [`mark_awaiting_burst_drain`] finds no
    /// marked ticket, so the filter suppresses the notify and there is no
    /// signal for an early-armed waiter to catch. This counter is the level
    /// the waiter can still observe afterwards — see
    /// [`TicketGuard::drain_epoch`].
    drain_epoch: u64,
}

impl Lane {
    fn is_empty(&self) -> bool {
        self.tickets.is_empty() && self.settling.is_empty() && self.recovery.is_empty()
    }
}

fn lanes() -> &'static Mutex<HashMap<String, Lane>> {
    static LANES: OnceLock<Mutex<HashMap<String, Lane>>> = OnceLock::new();
    LANES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_ticket() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn lock() -> crate::sync_primitives::MutexGuard<'static, HashMap<String, Lane>> {
    lanes().lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Registration {
    // Raw FIFO waiters do not reserve a cross-lane run ID.
    Untracked,
    // Reserve the run ID but keep the selection and its grant process-local.
    LiveFeedback,
    Journaled,
}

/// Join the back of the session key's FIFO lane.
///
/// Returns `None` when the lane is at `max_per_session` (`REJECT_NEWEST`).
///
/// **Call this synchronously on the arrival path, before spawning the delivery
/// task.** Registering inside the spawned task made lane order depend on task
/// scheduling rather than arrival order, so two messages sent a millisecond
/// apart could enqueue inverted — defeating the FIFO guarantee this module
/// exists to provide.
#[must_use]
pub fn register(session_key: &str, max_per_session: usize, run_id: &str) -> Option<TicketGuard> {
    register_ticket(
        session_key,
        max_per_session,
        run_id,
        Registration::Untracked,
    )
}

fn register_ticket(
    session_key: &str,
    max_per_session: usize,
    run_id: &str,
    registration: Registration,
) -> Option<TicketGuard> {
    register_locked(
        &mut lock(),
        session_key,
        max_per_session,
        run_id,
        registration,
    )
}

fn register_locked(
    map: &mut HashMap<String, Lane>,
    session_key: &str,
    max_per_session: usize,
    run_id: &str,
    registration: Registration,
) -> Option<TicketGuard> {
    // Live feedback shares the same run identity across lanes as durable requests.
    if registration != Registration::Untracked
        && map
            .values()
            .any(|lane| lane.tickets.iter().any(|ticket| ticket.run_id == run_id))
    {
        return None;
    }
    let lane = map.entry(session_key.to_string()).or_default();
    if lane.settling.contains(run_id) {
        return None;
    }
    // A cancelled worker may still hold its ticket while retiring.
    if lane.tickets.iter().filter(|t| !t.cancelled).count() >= max_per_session {
        return None;
    }
    Some(push_ticket(
        lane,
        session_key,
        run_id,
        None,
        registration == Registration::Journaled,
    ))
}

fn push_ticket(
    lane: &mut Lane,
    session_key: &str,
    run_id: &str,
    panel_draft: Option<PanelDraft>,
    journaled: bool,
) -> TicketGuard {
    let ticket = next_ticket();
    lane.tickets.push_back(Ticket {
        id: ticket,
        journaled,
        run_id: run_id.to_string(),
        enqueued_at: Instant::now(),
        cancelled: false,
        awaiting_burst_drain: false,
        panel_draft,
    });
    TicketGuard {
        session_key: session_key.to_string(),
        ticket,
    }
}

pub(crate) fn workspace_evidence(
    request: &crate::gateway::execution_engine::RunRequest,
) -> crate::session::events::WorkspaceEvidence {
    use crate::session::events::WorkspaceEvidence;
    let evidence = request.workspace_override.as_ref().map_or(
        WorkspaceEvidence::NoWorkspace,
        crate::sandbox::context::ExecWorkspace::workspace_evidence,
    );
    match directory_binding(&request.metadata) {
        Ok(binding) => evidence.with_session_directory(binding.as_ref()),
        Err(_) => WorkspaceEvidence::Unverified,
    }
}

pub(crate) fn validated_directory(
    request: &crate::gateway::execution_engine::RunRequest,
) -> Result<
    Option<crate::projects::DirectoryBinding>,
    crate::gateway::execution_engine::ExecutionError,
> {
    use crate::gateway::execution_engine::ExecutionError;
    let directory = directory_binding(&request.metadata)
        .map_err(|reason| ExecutionError::Failed(reason.into()))?;
    if let Some(active) = directory
        .as_ref()
        .and_then(|binding| binding.selection.as_ref())
    {
        if request.workspace_path() != Some(active.cwd.as_path()) || !active.available() {
            return Err(ExecutionError::Failed(
                "project directory unavailable, select it again".into(),
            ));
        }
    }
    Ok(directory)
}

pub(crate) fn directory_binding(
    metadata: &HashMap<String, String>,
) -> Result<Option<crate::projects::DirectoryBinding>, &'static str> {
    metadata
        .get(crate::projects::DIRECTORY_KEY)
        .map(|s| serde_json::from_str(s).map_err(|_| "Invalid session directory evidence."))
        .transpose()
}

/// Live turns carry a transport grant. Goal continuations already resolved the actor.
pub(crate) enum PendingDirectory {
    Live { loopback: bool },
    Continuation { granted: bool },
}

pub(crate) async fn check_pending_directory(
    request: &mut crate::gateway::execution_engine::RunRequest,
    agent: &crate::gateway::agent_instance::AgentInstance,
    pending: PendingDirectory,
) -> Result<(), crate::gateway::execution_engine::ExecutionError> {
    use crate::gateway::execution_engine::ExecutionError;
    if !request
        .metadata
        .contains_key(crate::projects::DIRECTORY_KEY)
    {
        return Ok(());
    }
    let row = agent
        .session_store()
        .get_metadata(&request.session_key)
        .await
        .map_err(|_| ExecutionError::Failed("Session directory unavailable.".into()))?;
    match pending {
        PendingDirectory::Live { loopback } => {
            admit_live_directory(request, row.as_ref(), loopback, |subject| {
                crate::scope::authority::resolve(&subject)
            })
        }
        PendingDirectory::Continuation { granted } => verify_directory_replay(
            &request.metadata,
            request.workspace_path(),
            &request.session_key,
            row.as_ref(),
            granted,
            false,
        ),
    }
    .map_err(|reason| ExecutionError::Failed(reason.into()))
}

pub(crate) fn admit_live_directory(
    request: &mut crate::gateway::execution_engine::RunRequest,
    row: Option<&crate::gateway::session_store::types::SessionMetadata>,
    loopback: bool,
    resolve: impl FnOnce(
        crate::scope::authority::FireSubject<'_>,
    ) -> crate::scope::authority::FireAuthority,
) -> Result<(), &'static str> {
    use crate::gateway::fire_gate;
    // A task already has a durable owner before its first chat row is materialized.
    let subject = if row.is_none()
        && crate::projects::binding::worktree_session(&request.session_key).is_some()
    {
        fire_gate::subject_from_metadata(&request.metadata)
    } else {
        fire_gate::subject_for_session_row(row, &request.metadata)
    };
    let authority = resolve(subject);
    let granted = matches!(
        authority,
        crate::scope::authority::FireAuthority::Granted(_)
    );
    if !matches!(
        fire_gate::apply(authority, &mut request.metadata),
        fire_gate::FireVerdict::Proceed
    ) {
        return Err("Session directory permission could not be verified.");
    }
    verify_directory(
        &request.metadata,
        request.workspace_path(),
        &request.session_key,
        row,
        granted,
        loopback,
        directory_binding(&request.metadata)?.ok_or("Missing session directory evidence.")?,
    )
}

/// Recheck the actor and the frozen project after fire-time role capping.
/// An absent role represents the owner only with a fresh store grant. Never
/// infer local transport from a persisted queue record.
pub(crate) fn verify_directory_replay(
    metadata: &HashMap<String, String>,
    workspace: Option<&std::path::Path>,
    session_key: &crate::routing::session_key::SessionKey,
    row: Option<&crate::gateway::session_store::types::SessionMetadata>,
    granted: bool,
    loopback: bool,
) -> Result<(), &'static str> {
    let Some(binding) = directory_binding(metadata)? else {
        return Ok(());
    };
    if binding.selection.is_none() && workspace.is_none() {
        return Ok(());
    }
    verify_directory(
        metadata,
        workspace,
        session_key,
        row,
        granted,
        loopback,
        binding,
    )
}

// A live reset still carries the human turn's directory-switch grant.
fn verify_directory(
    metadata: &HashMap<String, String>,
    workspace: Option<&std::path::Path>,
    session_key: &crate::routing::session_key::SessionKey,
    row: Option<&crate::gateway::session_store::types::SessionMetadata>,
    granted: bool,
    loopback: bool,
    binding: crate::projects::DirectoryBinding,
) -> Result<(), &'static str> {
    use crate::gateway::handlers::session::{checked_selection, is_room, personal_key};
    let role = metadata
        .get("caller_role")
        .map(String::as_str)
        .or(granted.then_some("operator"));
    let task = crate::projects::binding::worktree_session(session_key);
    if !personal_key(session_key)
        || row.map_or(task.is_none(), is_room)
        || !crate::gateway::caller_identity::caller_may_choose_directory_as(role, loopback)
        || (!granted && !loopback)
    {
        return Err("Session directory permission could not be verified.");
    }
    let actual = if let Some(key) = task {
        // Queue workers have no ambient RPC principal. Use the fresh fire grant for
        // private-path checks. Execution rechecks Git ownership before using it.
        let refused = "Worktree session permission could not be verified.";
        let actor = crate::scope::scope_from_metadata(metadata)
            .filter(|_| granted)
            .ok_or(refused)?
            .owner_user_id;
        let store = crate::projects::ProjectStore::shared();
        let id = store
            .session_worktree(&key)
            .map_err(|_| refused)?
            .ok_or(refused)?;
        let tree = store.worktree(&id).map_err(|_| refused)?;
        crate::projects::authz::authorize_worktree(
            &actor,
            &tree,
            crate::projects::authz::WorktreeAction::Read,
            &store,
        )
        .map_err(|_| refused)?;
        let denied = crate::builtin_tools::file_ops::denied_paths_for(Some(&store), Some(&actor));
        workspace
            .and_then(|path| crate::projects::resolve_directory(path).ok())
            .filter(|selection| {
                selection.project_root == std::path::Path::new(&tree.path)
                    && !crate::builtin_tools::file_ops::path_is_denied(&selection.cwd, &denied)
            })
    } else {
        workspace
            .and_then(std::path::Path::to_str)
            .and_then(|raw| checked_selection(raw).ok())
    };
    let valid = match binding.selection {
        Some(selected) => {
            binding.revision > 0
                && workspace == Some(selected.cwd.as_path())
                && actual == Some(selected)
        }
        None if workspace.is_none() => !metadata.contains_key("project_root"),
        None => actual.is_some(),
    };
    if !valid {
        return Err("The session directory is unavailable or its project changed. Select a directory again.");
    }
    Ok(())
}

/// Join or atomically replace the issuer's pending drafts at the back of the
/// existing lane. For replacement the caller holds the session admission lock.
pub(crate) fn register_panel_draft(
    request: &mut crate::gateway::execution_engine::RunRequest,
    issuer: String,
    max_per_session: usize,
    force: bool,
) -> Result<TicketGuard, &'static str> {
    let workspace = workspace_evidence(request);
    workspace.verified_path()?;
    // A leading slash may be parsed later in execute(), even if it did not
    // have a typed command stamp when submitted.
    let command = request.input.trim_start().starts_with('/');
    let session_key = request.session_key.to_key_string();
    let mut map = lock();
    let mut empty_lane = Lane::default();
    let lane = map.get_mut(&session_key).unwrap_or(&mut empty_lane);
    let own_draft = |ticket: &Ticket| {
        !ticket.cancelled
            && ticket
                .panel_draft
                .as_ref()
                .is_some_and(|draft| draft.issuer == issuer)
    };
    let replace_count = if force {
        lane.tickets.iter().filter(|t| own_draft(t)).count()
    } else {
        0
    };
    let waiting = lane.tickets.iter().filter(|t| !t.cancelled).count();
    lane.panel_capacity = max_per_session;
    if waiting - replace_count >= max_per_session {
        return Err("The chat queue is full. Your draft was not sent.");
    }
    if !panel_attachments_fit(request.attachments.iter()) {
        return Err("The draft exceeds the limit of 10 attachments and 512 KiB per message.");
    }
    if force {
        if command {
            return Err("Slash commands cannot be submitted with force insert.");
        }
        let mut messages = Vec::with_capacity(replace_count + 1);
        let mut attachments = Vec::new();
        for draft in lane
            .tickets
            .iter()
            .filter(|t| own_draft(t))
            .filter_map(|t| t.panel_draft.as_ref())
        {
            if draft.workspace != workspace {
                return Err(
                    "Queued drafts use a different directory or revision. Your drafts were kept.",
                );
            }
            if draft.command {
                return Err("A queued slash command cannot be combined. Your drafts were kept.");
            }
            messages.push(draft.message.as_str());
            attachments.extend(draft.attachments.iter());
        }
        if !request.input.trim().is_empty() {
            messages.push(&request.input);
        }
        attachments.extend(request.attachments.iter());
        if messages.is_empty() && attachments.is_empty() {
            return Err("Force insert needs a message, attachment, or an owned queued draft.");
        }
        if !panel_attachments_fit(attachments.iter().copied()) {
            return Err(
                "Combined drafts exceed the limit of 10 attachments and 512 KiB per message.",
            );
        }
        request.input = messages.join("\n\n");
        request.attachments = attachments.into_iter().cloned().collect();
    }
    // Commit the merged draft before replacing old tickets or interrupting the active run.
    let locale = crate::gateway::i18n::Locale::from_config(
        request.metadata.get("locale").map(String::as_str),
    );
    let mut payload = durable::QueuedRunPayload::from_request(request, locale)
        .ok_or("Unable to retain draft input")?;
    payload.metadata.insert(
        crate::gateway::execution_engine::AUTHOR_USER_KEY.into(),
        issuer.clone(),
    );
    if !durable::record_for_review(payload) {
        return Err("Unable to persist queued draft");
    }
    if force {
        for ticket in lane.tickets.iter_mut().filter(|t| own_draft(t)) {
            // Keep the tombstone until the old worker drops its guard so a
            // worker already inside execute() cannot claim a run slot.
            ticket.cancelled = true;
        }
    }
    let draft = PanelDraft {
        workspace,
        issuer,
        message: request.input.clone(),
        attachments: request.attachments.clone(),
        command,
    };
    let ticket = push_ticket(lane, &session_key, &request.run_id, Some(draft), true);
    if replace_count != 0 {
        lane.wake.notify_waiters();
    }
    if !empty_lane.tickets.is_empty() {
        map.insert(session_key, empty_lane);
    }
    Ok(ticket)
}

pub(crate) fn ticket_cancelled(session_key: &str, run_id: &str) -> bool {
    lock().get(session_key).is_some_and(|lane| {
        lane.tickets
            .iter()
            .any(|t| t.run_id == run_id && t.cancelled)
    })
}

/// Join the FIFO lane of the session this run will **execute** on.
///
/// The entry point every arrival path uses. [`register`] takes a raw lane key
/// and stays public for this module's own tests, which exercise lane mechanics
/// on invented keys; production code has a request in hand and must not pick
/// the key itself, because the session a run is addressed to is not always the
/// session it runs on.
///
/// The one case where they differ today is a `/btw` side question, which runs
/// on a derived session ([`crate::gateway::btw::execution_session`]). Keying
/// its ticket on the conversation it was typed in breaks two things, and the
/// worse one runs the other way round from the obvious one:
///
/// 1. **The ticket never leaves.** [`mark_admitted`] withdraws a ticket from
///    the lane it is *given*, and `SessionRunRegistry::try_claim` gives it the
///    key the run **claimed**. A run that queued on the main lane and claims
///    the side key withdraws nothing: its ticket stays at the front of the main
///    lane for the whole side question, so every ordinary message in that
///    conversation parks behind it.
/// 2. **It waits behind, and takes a slot from, the main conversation.** A
///    main-lane ticket sits behind whatever is *waiting* there — a `queue`-mode
///    follower, a steer deferred for attachments or at `max_pending_steering` —
///    and consumes one of that lane's `max_per_session` slots, so a full main
///    lane rejects the side question outright.
///
/// What does **not** go wrong: waiting behind the running main turn. A running
/// run holds no ticket ([`mark_admitted`] withdrew it at claim), which is the
/// whole reason `Steer` and `Interrupt` can reach the engine mid-run. This lane
/// is a waiting room, not a run registry.
///
/// Either way nothing reports it: the engine's own gate, the tier and the seed
/// stay perfectly correct while the conversation gets slower and stranger.
///
/// Same arrival-path rule as [`register`]: call this synchronously, before
/// spawning the delivery task.
#[must_use]
pub fn register_run(
    addressed_to: &crate::routing::session_key::SessionKey,
    metadata: &HashMap<String, String>,
    max_per_session: usize,
    run_id: &str,
) -> Option<TicketGuard> {
    register_run_with_policy(
        addressed_to,
        metadata,
        max_per_session,
        run_id,
        Registration::Journaled,
    )
}

// Keep execution-lane derivation identical for live feedback and journaled runs.
fn register_run_with_policy(
    addressed_to: &crate::routing::session_key::SessionKey,
    metadata: &HashMap<String, String>,
    max_per_session: usize,
    run_id: &str,
    registration: Registration,
) -> Option<TicketGuard> {
    let lane = crate::gateway::btw::execution_session(addressed_to, metadata);
    register_ticket(&lane.to_key_string(), max_per_session, run_id, registration)
}

/// Register a journaled run on an already known lane. Live arrivals derive the
/// lane through [`register_run`] or its private policy variant. Recovery checks
/// the stored record and registers under the same lock in `claim_waiter`.
#[must_use]
pub fn register_run_in_lane(
    lane_key: &str,
    max_per_session: usize,
    run_id: &str,
) -> Option<TicketGuard> {
    register_ticket(lane_key, max_per_session, run_id, Registration::Journaled)
}

/// Signal that `session_key`'s run slot is free, so its front waiter may try.
///
/// Called from the engine's `SessionRunRegistry::release` — the one place a
/// session's claim is actually given up. Cheap and lock-scoped: a session with
/// no lane does nothing.
pub fn notify_slot_free(session_key: &str) {
    let wake = {
        let map = lock();
        map.get(session_key).map(|lane| Arc::clone(&lane.wake))
    };
    if let Some(wake) = wake {
        wake.notify_waiters();
    }
}

/// Record that the message that would become `run_id` on `session_key` was
/// refused mid-loop steering **for backpressure** — the running loop's
/// un-consumed steering burst is at `max_pending_steering`.
///
/// Called from `execution_engine::steering::try_inject_steering`'s cap branch.
/// A run that holds no ticket matches nothing and this is a no-op (fail open,
/// same posture as [`waiting_since`]).
///
/// # Why the lane needs to know
///
/// Every other wake edge answers "is the run slot free?". This waiter is not
/// waiting for the slot — the sibling it wants to steer must keep running for
/// the steer to mean anything — it is waiting for that sibling to *answer* its
/// burst. Without the mark, [`notify_burst_drained`] could not tell which lanes
/// have anything to gain from an assistant turn, and the documented
/// "redelivers once the burst drains" degraded to the `wake_fallback_secs`
/// tick.
///
/// # The check-then-mark window, and why arming early does not close it
///
/// The mark lands *after* the read that found the burst at the cap — and that
/// read is an `await` on the session log, so the window is a real one, not a
/// few instructions. A drain committing inside it calls
/// [`notify_burst_drained`] against a lane with no marked ticket, the filter
/// there suppresses the wake, and **no signal is emitted at all**. Arming the
/// lane's `Notify` before the attempt (which `deliver_with_ticket` does, and
/// which is what makes a drain landing *after* the mark safe) cannot rescue a
/// signal that was never fired.
///
/// Nor is the residual cost merely "one turn". An assistant turn drains the
/// whole burst at once, so the next drain edge is the next turn — and if the
/// drained turn was the run's last, the waiter sleeps until
/// [`notify_slot_free`] and the steer degrades into a *separate run*, which is
/// the failure this wake edge exists to remove.
///
/// So the window is closed on the level rather than the edge: `Lane::drain_epoch`
/// counts every drain regardless of marks, and the waiter compares it across
/// its attempt (`TicketGuard::drain_epoch`). Guarded by
/// `deliver::tests::a_drain_that_races_the_mark_does_not_park_the_deferred_steer`.
pub fn mark_awaiting_burst_drain(session_key: &str, run_id: &str) {
    let mut map = lock();
    let Some(lane) = map.get_mut(session_key) else {
        return;
    };
    if let Some(ticket) = lane.tickets.iter_mut().find(|t| t.run_id == run_id) {
        ticket.awaiting_burst_drain = true;
    }
}

/// Signal that `session_key`'s live loop just drained its steering burst (it
/// committed an assistant turn), so a steer refused for backpressure may now
/// fit.
///
/// Fired from the gateway's single "an event was appended" seam via
/// `execution_engine::steering::wake_lane_if_burst_drained`, which owns the
/// predicate for *which* events drain a burst (it is derived from
/// `count_pending_steering`, not restated).
///
/// Fires only for a lane that actually holds a backpressure-deferred waiter:
/// an assistant turn is a frequent event and waking `Queue`-mode waiters on
/// every one of them would replace their slot-free wake with a per-turn retry
/// storm, gaining nothing (only the slot can admit them).
pub fn notify_burst_drained(session_key: &str) {
    let wake = {
        let mut map = lock();
        let Some(lane) = map.get_mut(session_key) else {
            return;
        };
        // Count the drain first and unconditionally. The wake below is for
        // waiters already marked; the epoch is for the one that is about to
        // be — a drain landing inside the check-then-mark window emits no
        // wake at all, and this is the only trace of it left for that waiter
        // to find. Wrapping is not a correctness concern: the waiter compares
        // two reads for *inequality*, and a session would need 2^64 assistant
        // turns inside one delivery attempt to alias.
        lane.drain_epoch = lane.drain_epoch.wrapping_add(1);
        lane.tickets
            .iter()
            .any(|t| t.awaiting_burst_drain && !t.cancelled)
            .then(|| Arc::clone(&lane.wake))
    };
    if let Some(wake) = wake {
        wake.notify_waiters();
    }
}

/// Report that the engine has admitted the run `run_id` on `session_key`: it is
/// executing now, so it is no longer *waiting* and must stop holding the lane.
///
/// Called from the engine's `SessionRunRegistry::try_claim` — the one place a
/// session's run slot is actually taken, exactly mirroring [`notify_slot_free`]
/// on the release side. A run that never came through a lane (loop tick, goal
/// continuation, delegated child) matches no ticket and this is a no-op.
///
/// # Why the lane must let go here
///
/// The lane is a **waiting room**, not a run registry. `deliver_with_ticket`
/// holds its ticket across the whole `attempt()`, and `attempt()` *is* the agent
/// run — so without this the front ticket sat at the head of its lane for the
/// run's entire lifetime and every follow-up parked behind the very run it
/// wanted to change. That starved the two busy-input modes which only mean
/// anything while a sibling runs: `Steer` (inject into the live loop) and
/// `Interrupt` (cancel it). Both silently degraded to `Queue` — a mid-task
/// correction became a *separate* run after the first finished, and the Panel's
/// queue auto-drain (which documents its reliance on Steer coalescing) turned
/// one burst into N sequential runs.
///
/// Two smaller lies had the same root: `/stop` counted the message it was
/// stopping among the "queued messages dropped" it reports, and
/// `gateway.metrics.busy_queue.total_waiting` counted messages that had already
/// become runs — the opposite of that gauge's documented meaning.
pub fn mark_admitted(
    session_key: &str,
    run_id: &str,
) -> Result<Option<String>, crate::gateway::execution_engine::ExecutionError> {
    try_mark_admitted(session_key, run_id)
}

pub(crate) fn try_mark_admitted(
    session_key: &str,
    run_id: &str,
) -> Result<Option<String>, crate::gateway::execution_engine::ExecutionError> {
    mark_admitted_with(session_key, run_id, |_, _| {})
}

fn mark_admitted_with(
    session_key: &str,
    run_id: &str,
    settle: impl FnOnce(&str, durable::SettleReason),
) -> Result<Option<String>, crate::gateway::execution_engine::ExecutionError> {
    let admit = |id: &str| settle(id, durable::SettleReason::Admitted);
    match settle_waiting_ticket(session_key, run_id, None, Some(admit)) {
        TicketSettlement::Settled(issuer) => Ok(issuer),
        TicketSettlement::Missing => Ok(None),
        TicketSettlement::Unconfirmed => {
            Err(crate::gateway::execution_engine::ExecutionError::Failed(
                "Could not persist queue admission".into(),
            ))
        }
        TicketSettlement::Cancelled | TicketSettlement::Settling => {
            Err(crate::gateway::execution_engine::ExecutionError::Cancelled)
        }
    }
}

enum TicketSettlement {
    Settled(Option<String>),
    Unconfirmed,
    Settling,
    Missing,
    Cancelled,
}

fn settle_waiting_ticket(
    session_key: &str,
    run_id: &str,
    ticket_id: Option<u64>,
    settle: Option<impl FnOnce(&str)>,
) -> TicketSettlement {
    let (wake, issuer) = {
        let mut map = lock();
        let Some(lane) = map.get_mut(session_key) else {
            return TicketSettlement::Missing;
        };
        if lane.settling.contains(run_id) {
            return TicketSettlement::Settling;
        }
        let Some(index) = lane
            .tickets
            .iter()
            .position(|t| t.run_id == run_id && ticket_id.is_none_or(|id| id == t.id))
        else {
            return TicketSettlement::Missing;
        };
        if lane.tickets[index].cancelled {
            return TicketSettlement::Cancelled;
        }
        if ticket_id.is_none()
            && lane.tickets[index].journaled
            && !durable::record_admission(run_id)
        {
            return TicketSettlement::Unconfirmed;
        }
        let ticket = lane
            .tickets
            .remove(index)
            .expect("ticket found under lane lock");
        // Only a pending tombstone excludes purge. A retry stays queued on disk.
        if settle.is_some() {
            lane.settling.insert(ticket.run_id);
        }
        (
            Arc::clone(&lane.wake),
            ticket.panel_draft.map(|draft| draft.issuer),
        )
    };
    wake.notify_waiters();
    let Some(settle) = settle else {
        return TicketSettlement::Settled(issuer);
    };
    settle(run_id);
    let mut map = lock();
    if let Some(lane) = map.get_mut(session_key) {
        lane.settling.remove(run_id);
        if lane.is_empty() {
            map.remove(session_key);
        }
    }
    TicketSettlement::Settled(issuer)
}

/// When the still-waiting message that would become `run_id` joined
/// `session_key`'s lane, or `None` if it holds no ticket.
///
/// `None` covers three genuinely different callers and all three want the same
/// treatment — "no constraint from the lane": a run that never queued (loop
/// tick, goal continuation, delegated child, the OpenAI-compat surface), a run
/// whose ticket [`mark_admitted`] already withdrew, and a lane that has since
/// been garbage-collected.
///
/// # Why the admission gate needs this
///
/// `BusyInputMode::Interrupt` means "supersede the task that was running when I
/// sent this". Once [`mark_admitted`] let followers reach the engine mid-run
/// (Round-6), a *burst* of interrupt-mode messages read that as "supersede
/// whatever is running when my turn to ask comes round" — and what is running by
/// then is the run the message immediately ahead of me just became. Each queued
/// message killed its own predecessor milliseconds after the lane admitted it,
/// so an N-message burst left only the last one alive and N-1 turns of work
/// destroyed with nothing to show for them.
///
/// The correct predicate is temporal, and this is the half of it the lane owns:
/// a message may only cancel a run that was **already admitted when the message
/// began waiting**. Cheaper predicates are wrong in the same direction — "is the
/// target the run my own lane admitted most recently?" would also suppress a
/// genuine interrupt that arrives while a healthy sibling runs, which is the
/// entire reason the mode exists.
#[must_use]
pub fn waiting_since(session_key: &str, run_id: &str) -> Option<Instant> {
    let map = lock();
    map.get(session_key)?
        .tickets
        .iter()
        .find(|t| t.run_id == run_id)
        .map(|t| t.enqueued_at)
}

/// Abandon every message waiting on `session_key` and return how many were
/// dropped.
///
/// The explicit-stop counterpart to [`notify_slot_free`]: `/stop` means "I do
/// not want this work", and a queued backlog firing one message at a time right
/// after the stop is the opposite of that (codex clears pending input on
/// `Op::Interrupt` for the same reason).
///
/// **Only call this for an explicit user stop or clear.** The `Interrupt` busy-input
/// mode *depends* on the lane to restart the interrupting message after it
/// cancels the running sibling, so it must not purge.
///
/// Scoped to messages that are genuinely still waiting: the message that
/// already became the session's live run left the lane at
/// [`mark_admitted`], so the count reported back to the user ("N queued
/// messages dropped") no longer includes the run the stop is cancelling.
pub fn purge(session_key: &str) -> usize {
    let desktop = crate::gateway::router::SessionKey::from_key_string(session_key)
        .filter(crate::gateway::handoff::desktop_key);
    // Close the unclaimed records first. A scan which already read one must
    // either register before the lane sweep or see its tombstone afterwards.
    let side = desktop.map(|key| {
        durable::purge_desktop(session_key);
        crate::gateway::btw::side_key_for(&key).to_key_string()
    });
    let mut abandoned = Vec::new();
    let mut wakes = Vec::new();
    {
        let mut map = lock();
        for key in std::iter::once(session_key).chain(side.as_deref()) {
            if let Some(lane) = map.get_mut(key) {
                for ticket in &mut lane.tickets {
                    if !ticket.cancelled {
                        ticket.cancelled = true;
                        abandoned.push(ticket.run_id.clone());
                    }
                }
                wakes.push(Arc::clone(&lane.wake));
            }
        }
    }
    for run_id in &abandoned {
        durable::record_settled(run_id, durable::SettleReason::Purged);
    }
    for wake in wakes {
        wake.notify_waiters();
    }
    abandoned.len()
}

/// Abandon the single queued message that would have become `run_id`.
/// Returns `true` when a matching waiting ticket was found.
///
/// A message still in the lane has a `run_id` the client already knows (both
/// RPC handlers return it up front) but no entry in the engine's `active_runs`,
/// so `ExecutionEngine::cancel` cannot reach it — without this, a Panel user
/// facing a queued bubble had no way to stop it. Run-scoped counterpart to the
/// session-scoped [`purge`].
pub fn cancel_queued_run(run_id: &str) -> bool {
    let (found, wake) = {
        let mut map = lock();
        let hit = map.iter_mut().find_map(|(_, lane)| {
            lane.tickets
                .iter_mut()
                .find(|t| t.run_id == run_id && !t.cancelled)
                .map(|t| {
                    t.cancelled = true;
                    Arc::clone(&lane.wake)
                })
        });
        (hit.is_some(), hit)
    };
    // Tombstone arm: same reason as `purge` — an explicit stop must survive
    // a restart instead of re-delivering the message the user cancelled.
    if found {
        durable::record_settled(run_id, durable::SettleReason::Cancelled);
    }
    if let Some(wake) = wake {
        wake.notify_waiters();
    }
    found
}

/// The session that owns the queued run `run_id`, if it is still waiting.
///
/// Inverse of the lookup inside [`cancel_queued_run`]: the lane is keyed by
/// session, the ticket by run id, and a run id on its own says nothing about
/// who owns it until the lanes are searched. The gateway's run-ownership gate
/// needs that owner: possession of a run id must not be authority to cancel
/// someone else's run.
pub fn session_of_queued_run(run_id: &str) -> Option<String> {
    let map = lock();
    map.iter().find_map(|(key, lane)| {
        lane.tickets
            .iter()
            .find(|t| t.run_id == run_id && !t.cancelled)
            .map(|_| key.clone())
    })
}

/// Total messages waiting across all sessions, plus the per-session breakdown
/// (deepest first). Feeds `gateway.metrics.run_concurrency` so an operator can
/// see backlog the same way they see run-slot saturation.
/// A cancelled ticket is not counted. [`purge`] / [`cancel_queued_run`] mark
/// rather than remove — the waiter owns its guard and drops it when it next
/// wakes — so between the stop and that wake the lane still holds tickets whose
/// messages have already been abandoned. Counting them reports a backlog the
/// user just cancelled, which is the same class of lie `mark_admitted` fixed on
/// the other side (a message that had already become a run counted as
/// waiting). `total_waiting` means what it says: messages that may still run.
#[must_use]
pub fn snapshot() -> BusyQueueSnapshot {
    let map = lock();
    let mut per_session: Vec<(String, usize)> = map
        .iter()
        .map(|(key, lane)| {
            (
                key.clone(),
                lane.tickets.iter().filter(|t| !t.cancelled).count(),
            )
        })
        .filter(|(_, depth)| *depth > 0)
        .collect();
    per_session.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    BusyQueueSnapshot {
        total_waiting: per_session.iter().map(|(_, n)| *n).sum(),
        per_session,
    }
}

pub use aleph_protocol::queue::PendingRun;

/// Messages still waiting on `session_key`, in lane order.
///
/// Cancelled tickets are neither listed nor counted, matching [`snapshot`]'s
/// `total_waiting` contract and [`TicketGuard::ahead`].
///
/// # Known limit: a `/btw` side question's ticket is invisible here
///
/// `session_key` here is the caller's **addressed** session (`chat.history`
/// is keyed by conversation), but [`register_run`] deliberately keys a
/// side question's ticket on its **derived** execution session
/// ([`crate::gateway::btw::execution_session`]) — see that function's doc
/// for why. So a queued side question's ticket lives in a lane this
/// function can never look up by the addressed key. The live
/// `StreamEvent::RunQueued` frame does not have this gap: it carries the
/// addressed session key regardless of which lane the ticket sits in (see
/// `busy_queue::spawn`'s `report` closure), so a client attached to the
/// conversation still sees the transient frame — it just never lands in
/// this snapshot. Fixing the mismatch is a separate decision; this
/// function's key is not to be changed to chase it (see [`register_run`]'s
/// doc for what keying it on the addressed session costs instead).
#[must_use]
pub fn pending_for(session_key: &str) -> Vec<PendingRun> {
    pending_for_issuer(session_key, None, false)
}

pub(crate) fn pending_for_caller(session_key: &str) -> Vec<PendingRun> {
    let issuer = crate::gateway::caller_identity::current_session_control_user();
    pending_for_issuer(
        session_key,
        issuer.as_deref(),
        crate::gateway::caller_identity::caller_may_choose_directory(),
    )
}

fn queued_directory(
    workspace: &crate::session::events::WorkspaceEvidence,
) -> Option<aleph_protocol::SessionDirectory> {
    use crate::session::events::WorkspaceEvidence::{SessionDefault, SessionDirectory as Selected};
    use aleph_protocol::{DirectoryState, SessionDirectory};
    let (revision, path) = match workspace {
        Selected { revision, cwd, .. } => (*revision, Some(cwd.as_str())),
        SessionDefault { revision, path } => (*revision, path.as_deref()),
        _ => return None,
    };
    let cwd = path.map(|p| crate::utils::paths::display_string(std::path::Path::new(p)));
    Some(SessionDirectory {
        revision,
        state: if cwd.is_some() {
            DirectoryState::Selected
        } else {
            DirectoryState::Default
        },
        cwd,
        project_root: None,
    })
}

fn pending_for_issuer(
    session_key: &str,
    issuer: Option<&str>,
    authorized: bool,
) -> Vec<PendingRun> {
    let map = lock();
    let Some(lane) = map.get(session_key) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut ahead = 0u16;
    for t in &lane.tickets {
        if t.cancelled {
            continue;
        }
        let own_draft = t
            .panel_draft
            .as_ref()
            .filter(|draft| Some(draft.issuer.as_str()) == issuer);
        out.push(PendingRun {
            run_id: t.run_id.clone(),
            ahead,
            directory: own_draft
                .filter(|_| authorized)
                .and_then(|draft| queued_directory(&draft.workspace)),
            message: own_draft.map(|draft| draft.message.clone()),
            owned: own_draft.filter(|draft| !draft.command).map(|_| true),
        });
        ahead = ahead.saturating_add(1);
    }
    out
}

/// Observability view of the wait lanes. See [`snapshot`].
#[derive(Debug, Clone, Default)]
pub struct BusyQueueSnapshot {
    pub total_waiting: usize,
    /// `(session_key, depth)`, deepest first; empty lanes omitted.
    pub per_session: Vec<(String, usize)>,
}

/// RAII lane membership: joins on [`register`], leaves on `Drop`.
///
/// The `Drop` impl is load-bearing — a panic anywhere while the ticket is held
/// (e.g. inside the execution adapter the waiter awaits) unwinds the task and
/// would otherwise leave a corpse ticket in the lane; once that corpse reached
/// the front, every ticket behind it saw `is_front == false` forever (the
/// fail-open clause only rescues tickets NOT in the lane) and the session's
/// delivery lane was wedged until daemon restart. The other half of this
/// delivery pipeline makes the same move for the session claim
/// (`execution_engine::gate::RunSlot`).
pub struct TicketGuard {
    session_key: String,
    ticket: u64,
}

impl TicketGuard {
    /// Distinguishes successive tickets for the same run.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.ticket
    }

    /// The session key this ticket waits on.
    #[must_use]
    pub fn session_key(&self) -> &str {
        &self.session_key
    }

    /// Whether this ticket is at the front of its lane and may attempt
    /// delivery.
    ///
    /// A lane or ticket that no longer exists fails **open** (`true`): the
    /// engine's busy gate is the real authority, so the worst case of a stale
    /// ticket is one redundant delivery attempt, never a stuck message.
    #[must_use]
    pub fn is_front(&self) -> bool {
        let map = lock();
        match map.get(&self.session_key) {
            Some(lane) => match lane.tickets.iter().find(|t| !t.cancelled) {
                Some(front) => {
                    if front.id == self.ticket {
                        true
                    } else if !lane.tickets.iter().any(|t| t.id == self.ticket) {
                        tracing::debug!(
                            session = %self.session_key,
                            ticket = self.ticket,
                            "stale ticket not in lane; failing open"
                        );
                        true
                    } else {
                        false
                    }
                }
                None => true,
            },
            None => {
                tracing::debug!(
                    session = %self.session_key,
                    ticket = self.ticket,
                    "session lane not found; failing open"
                );
                true
            }
        }
    }

    /// How many messages ahead of this one may still run.
    ///
    /// The wire value behind `StreamEvent::RunQueued.ahead`, so it answers the
    /// only question a waiting user asks. Counts with `snapshot`'s contract,
    /// not the raw deque length: a cancelled ticket ahead of me will never
    /// become a run, and telling the user to wait for it is the same class of
    /// lie `mark_admitted` removed on the other side.
    ///
    /// Fails **open** (`0`) when this ticket is no longer in its lane —
    /// withdrawn by `mark_admitted`, dropped, or the lane garbage-collected —
    /// the same posture as [`Self::is_front`] and `Self::drain_epoch`. `0`
    /// renders as "about to start", and whatever happens next (`RunAccepted`
    /// or `RunError`) overwrites that phase, so a stale open answer costs one
    /// frame, never a stuck UI.
    ///
    /// Saturates at `u16::MAX`; the lane cap (`max_per_session`, default 32)
    /// is three orders of magnitude below it.
    #[must_use]
    pub fn ahead(&self) -> u16 {
        let map = lock();
        let Some(lane) = map.get(&self.session_key) else {
            return 0;
        };
        let mut ahead = 0u16;
        for t in &lane.tickets {
            if t.id == self.ticket {
                return ahead;
            }
            if !t.cancelled {
                ahead = ahead.saturating_add(1);
            }
        }
        0
    }

    /// Whether an explicit stop abandoned this message while it waited —
    /// either a session-wide [`purge`] or a run-scoped [`cancel_queued_run`].
    /// A ticket that is no longer in its lane reads `false` (fail open, same
    /// posture as [`Self::is_front`]).
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        lock().get(&self.session_key).is_some_and(|lane| {
            lane.tickets
                .iter()
                .any(|t| t.id == self.ticket && t.cancelled)
        })
    }

    /// This session's steering-burst drain count.
    ///
    /// Snapshotted by the wait loop before a delivery attempt and re-read after
    /// one that deferred for backpressure: [`notify_burst_drained`] bumps it
    /// even when no ticket is marked yet, so it is the one observable trace of
    /// a drain that fired inside the check-then-mark window and emitted no
    /// wake. A missing lane reads `0` — the value is only ever compared
    /// against another read of the same lane, so a lane that is not there
    /// simply never reports movement (fail open, same posture as
    /// [`Self::is_front`]).
    #[must_use]
    pub(super) fn drain_epoch(&self) -> u64 {
        lock()
            .get(&self.session_key)
            .map_or(0, |lane| lane.drain_epoch)
    }

    /// Whether this ticket was deferred by steering backpressure — i.e. it is
    /// waiting for the running loop's burst to drain rather than for the run
    /// slot to free. Set by [`mark_awaiting_burst_drain`].
    ///
    /// Gates the epoch comparison in the wait loop: an ordinary `Queue`-mode
    /// waiter can only be helped by the slot, so letting it retry on every
    /// assistant turn would trade its one slot-free wake for a per-turn retry
    /// storm that gains it nothing.
    #[must_use]
    pub(super) fn awaits_burst_drain(&self) -> bool {
        lock().get(&self.session_key).is_some_and(|lane| {
            lane.tickets
                .iter()
                .any(|t| t.id == self.ticket && t.awaiting_burst_drain)
        })
    }

    /// The wake handle to park on. Grabbed as an `Arc` so the waiter can await
    /// without holding the lane lock.
    pub(super) fn wake_handle(&self) -> Arc<Notify> {
        let mut map = lock();
        Arc::clone(&map.entry(self.session_key.clone()).or_default().wake)
    }
}

impl Drop for TicketGuard {
    fn drop(&mut self) {
        // Leaving the lane promotes whoever is behind us, so wake them. A
        // ticket already withdrawn by `mark_admitted` simply finds nothing to
        // remove. A lane without recovery data or replay receipts can be removed
        // once empty; retained recovery state follows the Core process lifetime.
        let wake = {
            let mut map = lock();
            let Some(lane) = map.get_mut(&self.session_key) else {
                return;
            };
            lane.tickets.retain(|t| t.id != self.ticket);
            let wake = Arc::clone(&lane.wake);
            if lane.is_empty() {
                map.remove(&self.session_key);
            }
            wake
        };
        wake.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAP: usize = 32;

    /// Production code takes its ticket through [`register_run`] or its policy variant, which picks
    /// the lane from the request. Reaching for the raw-key [`register`] is how
    /// an arrival path silently keys a run on the wrong session — and the
    /// failure is invisible everywhere else: the engine's gate, the tier and
    /// the seed all stay correct while the run waits behind a stranger.
    ///
    /// Phrased over *whichever* files call it, not over a list of the two that
    /// do today, so a third arrival path inherits the requirement instead of
    /// having to be told. Source-level because the two functions are
    /// indistinguishable at runtime once the key is a string.
    ///
    /// Two stated bounds, because a census that does not declare its edges is
    /// read as covering everything:
    ///
    /// * **Directory.** `src/gateway/` only. A lane registration needs a
    ///   `RunRequest`, which is a gateway type; outside that tree this is blind.
    /// * **Spelling.** Outside this module it matches the module-pathed form
    ///   (`busy_queue::register(`). A caller who writes
    ///   `use crate::gateway::busy_queue::register;` and then a bare
    ///   `register(&key, …)` is invisible to it. Verified as an empty class
    ///   today — the only `use crate::gateway::busy_queue::{…}` outside this
    ///   module imports `deliver_with_ticket`/`DeliveryOutcome` — and matching
    ///   the bare form everywhere is not the fix: this tree has a dozen
    ///   unrelated `register` verbs (`channel_registry`, the interface plugin
    ///   table, `RunningRegistration`), and a name is not a callee.
    #[test]
    fn no_production_arrival_path_picks_its_own_lane_key() {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }

        let gateway = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/gateway");
        // Only this file, not the whole module: `spawn.rs` is an arrival path
        // like any other and must be scanned, or breaking the one caller
        // outside the module would empty the census and report itself as "the
        // pattern rotted" instead of naming the offender.
        let definition_site = gateway.join("busy_queue").join("mod.rs");
        let mut files = Vec::new();
        walk(&gateway, &mut files);

        let mut offenders: Vec<String> = Vec::new();
        let mut derived_callers = 0usize;
        for path in files {
            // This file owns the raw form; `register_run` is built on it.
            if path == definition_site {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            // Queue fixtures also live in modules gated by a parent's `#[cfg(test)]`.
            let production = crate::utils::source_scan::production_text(&path, &text);
            let rel = path
                .strip_prefix(env!("CARGO_MANIFEST_DIR"))
                .unwrap_or(&path)
                .display()
                .to_string();
            // Inside this module the two are imported and called bare; outside
            // it they can only be reached through the module path. Matching the
            // bare form everywhere would sweep in a dozen unrelated `register`
            // verbs that live in this tree (`channel_registry`, the interface
            // plugin table, `RunningRegistration`) — a name is not a callee.
            let inside_module = path.starts_with(gateway.join("busy_queue"));
            for (n, line) in production.lines().enumerate() {
                // Comments describe, they do not call.
                let code = line.split("//").next().unwrap_or_default();
                let calls = |name: &str| {
                    if inside_module {
                        code.match_indices(&format!("{name}("))
                            .any(|(i, _)| !code[..i].ends_with('.'))
                    } else {
                        code.contains(&format!("busy_queue::{name}("))
                    }
                };
                if calls("register_run") || calls("register_run_with_policy") {
                    derived_callers += 1;
                } else if calls("register") {
                    offenders.push(format!("{rel}:{}: {}", n + 1, line.trim()));
                }
            }
        }

        assert!(
            derived_callers >= 1,
            "the scan found no `register_run` caller at all, so its green means \
             nothing — the arrival paths moved or the pattern stopped matching"
        );
        assert!(
            offenders.is_empty(),
            "these pick a lane key themselves instead of letting `register_run` \
             derive it from the request. A `/btw` side question they carry then \
             strands its own ticket on the main lane for the whole side \
             question (`mark_admitted` withdraws only from the lane the run \
             CLAIMED), and waits behind, and takes a `max_per_session` slot \
             from, whatever is WAITING there. Not behind the running main turn \
             — that one holds no ticket at all. All of it silent:\n  {}",
            offenders.join("\n  ")
        );
    }

    // Tests share one process-global lane map, so each test uses a unique
    // session key to stay isolated under the parallel test runner.

    /// The lane's half of the interrupt-burst rule. What the gate needs is not
    /// "is this message queued" but "since when" — and the answer has to
    /// survive the predecessor being admitted out from under it.
    #[test]
    fn waiting_since_reports_arrival_and_stops_reporting_once_admitted() {
        let key = "agent:since";
        assert_eq!(
            waiting_since(key, "run-1"),
            None,
            "no lane, no ticket, no constraint"
        );

        let first = register(key, CAP, "run-1").expect("lane accepts");
        let t1 = waiting_since(key, "run-1").expect("a queued message names when it arrived");

        let second = register(key, CAP, "run-2").expect("lane accepts");
        let t2 = waiting_since(key, "run-2").expect("so does the follower");
        assert!(t2 >= t1, "arrival order is monotonic on the lane");

        assert_eq!(
            waiting_since(key, "run-absent"),
            None,
            "a run that never queued is unconstrained, not blocked"
        );

        // Admission withdraws the ticket, so the run that is now EXECUTING no
        // longer reports a wait — which is what makes it a legitimate
        // interrupt target for anything that arrives from here on.
        mark_admitted(key, "run-1").unwrap();
        assert_eq!(waiting_since(key, "run-1"), None);
        assert_eq!(
            waiting_since(key, "run-2"),
            Some(t2),
            "the follower's own arrival instant is unchanged by its \
             predecessor's admission — that is the whole point"
        );

        drop(first);
        drop(second);
    }

    #[test]
    fn tickets_deliver_in_fifo_order() {
        let s = "bq-test-fifo";
        let first = register(s, CAP, "r").unwrap();
        let second = register(s, CAP, "r").unwrap();
        let third = register(s, CAP, "r").unwrap();

        assert!(first.is_front());
        assert!(!second.is_front());
        assert!(!third.is_front());

        // Front delivers (guard dropped) → next in arrival order is promoted.
        drop(first);
        assert!(second.is_front());
        assert!(!third.is_front());
    }

    #[test]
    fn mid_queue_removal_preserves_order_of_the_rest() {
        let s = "bq-test-mid-removal";
        let first = register(s, CAP, "r").unwrap();
        let second = register(s, CAP, "r").unwrap();
        let third = register(s, CAP, "r").unwrap();

        // A waiter that gives up (deadline) from the middle must not block
        // or reorder the others.
        drop(second);
        assert!(first.is_front());
        assert!(!third.is_front());
        drop(first);
        assert!(third.is_front());
    }

    #[test]
    fn full_lane_rejects_newest() {
        let s = "bq-test-overflow";
        let mut guards: Vec<TicketGuard> =
            (0..CAP).map(|_| register(s, CAP, "r").unwrap()).collect();
        assert!(
            register(s, CAP, "r").is_none(),
            "lane at cap must reject newest"
        );

        // Draining one slot re-admits new arrivals.
        guards.remove(0); // dropped
        let _readmitted = register(s, CAP, "r").expect("freed slot re-admits");
    }

    #[test]
    fn cap_is_the_configured_value_not_a_constant() {
        let s = "bq-test-configured-cap";
        let _a = register(s, 2, "r").unwrap();
        let _b = register(s, 2, "r").unwrap();
        assert!(
            register(s, 2, "r").is_none(),
            "an operator-lowered cap must actually bind"
        );
    }

    #[test]
    fn unknown_lane_and_stale_ticket_fail_open() {
        // No lane at all → deliver.
        let orphan = TicketGuard {
            session_key: "bq-test-no-lane".to_string(),
            ticket: 999,
        };
        assert!(orphan.is_front());
        std::mem::forget(orphan); // no lane to clean up

        // Lane exists but the ticket is not in it → deliver; the engine gate is
        // authoritative, a stale ticket must never wedge.
        let s = "bq-test-stale";
        let _held = register(s, CAP, "r").unwrap();
        let stale = TicketGuard {
            session_key: s.to_string(),
            ticket: 12_345_678,
        };
        assert!(stale.is_front());
    }

    #[test]
    fn empty_lane_is_garbage_collected() {
        let s = "bq-test-gc";
        let t = register(s, CAP, "r").unwrap();
        drop(t);
        assert!(
            !lock().contains_key(s),
            "empty lane must be removed from the map"
        );
    }

    #[test]
    fn panic_while_holding_ticket_releases_the_lane() {
        // The RAII guard's whole reason to exist: a front waiter that panics
        // while holding its ticket must not leave a corpse at the head of the
        // lane (a leaked front ticket blocked everyone behind it forever).
        let s = "bq-test-panic";
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _front = register(s, CAP, "r").unwrap();
            panic!("simulated adapter panic while holding the front ticket");
        }));
        // Had the front ticket leaked, this later arrival would sit behind the
        // corpse (`is_front == false`) until daemon restart.
        let waiting = register(s, CAP, "r").unwrap();
        assert!(waiting.is_front(), "corpse ticket must not wedge the lane");
    }

    #[test]
    fn distinct_session_keys_do_not_block_each_other() {
        // Two different sessions (same agent in production) get independent
        // lanes → both are immediately front (true cross-session parallelism).
        let s1 = "bq-test-agentX|conv-1";
        let s2 = "bq-test-agentX|conv-2";
        let t1 = register(s1, CAP, "r").unwrap();
        let t2 = register(s2, CAP, "r").unwrap();
        assert!(t1.is_front(), "session-1 lane is its own front");
        assert!(
            t2.is_front(),
            "session-2 lane is its own front — not blocked by session-1"
        );
    }

    #[test]
    fn purge_marks_every_waiter_and_reports_the_count() {
        let s = "bq-test-purge";
        let a = register(s, CAP, "r").unwrap();
        let b = register(s, CAP, "r").unwrap();
        assert!(!a.is_cancelled());

        assert_eq!(purge(s), 2, "purge reports how many were waiting");
        assert!(a.is_cancelled());
        assert!(b.is_cancelled());

        // A purge already applied is not re-counted, and a later arrival on the
        // same lane starts clean (the flag is per ticket, not per lane).
        assert_eq!(purge(s), 0, "already-cancelled tickets are not re-counted");
        let fresh = register(s, CAP, "r").unwrap();
        assert!(
            !fresh.is_cancelled(),
            "a message that arrived after the stop must not inherit it"
        );
    }

    #[test]
    fn purge_on_an_idle_session_is_a_no_op() {
        assert_eq!(purge("bq-test-purge-idle"), 0);
    }

    /// `/stop` reports "N queued messages dropped" to the user. The message the
    /// user is actually stopping already became a run, so counting it made that
    /// number a lie — and would have marked a live run's ticket cancelled.
    #[test]
    fn purge_ignores_a_run_the_engine_already_admitted() {
        let s = "bq-test-purge-admitted";
        let running = register(s, CAP, "run-live").unwrap();
        let waiting = register(s, CAP, "run-queued").unwrap();
        mark_admitted(s, "run-live").unwrap();

        assert_eq!(purge(s), 1, "only the still-waiting message is dropped");
        assert!(waiting.is_cancelled());
        assert!(
            !running.is_cancelled(),
            "a message that already became a run is not a queued message"
        );
    }

    /// `gateway.metrics.busy_queue.total_waiting` is documented as the backlog
    /// that has **not** become a run yet (its sibling gauge
    /// `run_concurrency.waiting` covers runs blocked on the semaphore). Counting
    /// the admitted run here inflated every busy session by one.
    #[test]
    fn snapshot_excludes_a_run_the_engine_already_admitted() {
        let s = "bq-test-snap-admitted";
        let _running = register(s, CAP, "run-live").unwrap();
        let _waiting = register(s, CAP, "run-queued").unwrap();
        mark_admitted(s, "run-live").unwrap();

        let snap = snapshot();
        let depth = snap
            .per_session
            .iter()
            .find(|(k, _)| k == s)
            .map(|(_, d)| *d);
        assert_eq!(depth, Some(1), "only the waiting message counts as backlog");
    }

    /// The other half of that gauge's honesty. A stop marks tickets rather than
    /// removing them — the waiter owns its guard — so between the purge and the
    /// waiter's next wake the lane still holds them. Reporting a backlog the
    /// user just cancelled is the same lie in the other direction.
    #[test]
    fn snapshot_excludes_messages_an_explicit_stop_already_abandoned() {
        let s = "bq-test-snap-purged";
        let _a = register(s, CAP, "run-a").unwrap();
        let _b = register(s, CAP, "run-b").unwrap();
        assert_eq!(purge(s), 2);

        let depth = snapshot()
            .per_session
            .iter()
            .find(|(k, _)| k == s)
            .map(|(_, d)| *d);
        assert_eq!(
            depth, None,
            "a fully purged lane is empty backlog, even before its waiters wake"
        );
    }

    #[test]
    fn mark_admitted_is_a_no_op_for_runs_that_never_queued() {
        // Loop ticks, goal continuations and delegated children reach
        // `try_claim` without ever taking a ticket.
        mark_admitted("bq-test-admit-unknown-session", "run-x").unwrap();

        let s = "bq-test-admit-unknown-run";
        let held = register(s, CAP, "run-a").unwrap();
        mark_admitted(s, "some-other-run").unwrap();
        assert!(
            held.is_front(),
            "an unrelated admission must not disturb us"
        );
        assert_eq!(purge(s), 1, "and must not silently drop the ticket");
    }

    #[test]
    fn a_lane_emptied_by_admission_is_garbage_collected() {
        let s = "bq-test-admit-gc";
        let held = register(s, CAP, "run-a").unwrap();
        mark_admitted(s, "run-a").unwrap();
        assert!(
            !lock().contains_key(s),
            "withdrawing the last ticket must remove the lane, like Drop does"
        );
        // The guard is still alive for the run's lifetime; dropping it later
        // must stay a clean no-op.
        drop(held);
        assert!(!lock().contains_key(s));
    }

    #[test]
    fn cancel_queued_run_targets_exactly_one_ticket() {
        // Run ids are a PROCESS-GLOBAL namespace here: `cancel_queued_run`
        // scans every lane, not just this session's, so a test that reaches
        // across lanes must not reuse an id a concurrent test holds. Two of
        // `deliver.rs`'s tests used to hold live tickets literally named
        // "run-b" while this one cancelled by that name — flaky, and only
        // under enough parallel load to line the schedules up.
        let s = "bq-test-cancel-run";
        let a = register(s, CAP, "bq-cancel-a").unwrap();
        let b = register(s, CAP, "bq-cancel-b").unwrap();

        assert!(cancel_queued_run("bq-cancel-b"));
        assert!(b.is_cancelled());
        assert!(!a.is_cancelled(), "siblings must be untouched");

        // A run id that is not queued (already running, or finished) is a miss,
        // so the caller can fall through to the engine's own cancel path.
        assert!(!cancel_queued_run("bq-cancel-not-queued"));
        // Re-cancelling the same ticket is also a miss (already abandoned).
        assert!(!cancel_queued_run("bq-cancel-b"));
    }

    /// `ahead` counts messages that may still run, matching `snapshot`'s
    /// `total_waiting` contract — a cancelled ticket ahead of me will never
    /// become a run, so reporting it would tell the user to wait for something
    /// that is already gone.
    #[test]
    fn ahead_counts_only_tickets_that_may_still_run() {
        // Process-global run-id namespace — see the comment on
        // `cancel_queued_run_targets_exactly_one_ticket`.
        let s = "sess-ahead-live";
        let a = register(s, CAP, "ahead-live-a").expect("a");
        let b = register(s, CAP, "ahead-live-b").expect("b");
        let c = register(s, CAP, "ahead-live-c").expect("c");

        assert_eq!(a.ahead(), 0, "front ticket has nobody ahead of it");
        assert_eq!(b.ahead(), 1);
        assert_eq!(c.ahead(), 2);

        // Cancelling the middle one must shrink what `c` is told to wait for.
        assert!(cancel_queued_run("ahead-live-b"));
        assert_eq!(c.ahead(), 1, "a cancelled predecessor is not a wait");
        assert_eq!(a.ahead(), 0);
        drop((a, b, c));
    }

    /// Fail-open, same posture as `is_front` / `drain_epoch`: a ticket whose
    /// lane or entry is gone reports "nobody ahead". Reporting a stale positive
    /// would park a client's UI on a wait that no longer exists.
    #[test]
    fn ahead_fails_open_when_the_ticket_left_the_lane() {
        let s = "sess-ahead-gone";
        let a = register(s, CAP, "run-a").expect("a");
        let b = register(s, CAP, "run-b").expect("b");
        assert_eq!(b.ahead(), 1);

        // `mark_admitted` withdraws a ticket without touching its guard.
        mark_admitted(s, "run-a").unwrap();
        assert_eq!(b.ahead(), 0, "the ticket ahead was withdrawn");

        mark_admitted(s, "run-b").unwrap();
        assert_eq!(b.ahead(), 0, "own ticket withdrawn reads as fail-open 0");
        drop((a, b));
    }

    #[test]
    fn snapshot_reports_depth_deepest_first() {
        let shallow = "bq-test-snap|a";
        let deep = "bq-test-snap|b";
        let _s1 = register(shallow, CAP, "r").unwrap();
        let _d1 = register(deep, CAP, "r").unwrap();
        let _d2 = register(deep, CAP, "r").unwrap();

        let snap = snapshot();
        let seen: Vec<_> = snap
            .per_session
            .iter()
            .filter(|(k, _)| k.starts_with("bq-test-snap|"))
            .cloned()
            .collect();
        assert_eq!(
            seen,
            vec![(deep.to_string(), 2), (shallow.to_string(), 1)],
            "deepest lane first"
        );
        assert!(snap.total_waiting >= 3);
    }

    #[tokio::test]
    async fn waiter_is_woken_by_slot_free_without_polling() {
        // The point of the Notify: a waiter parks and is released by the
        // engine's slot-free edge, not by a timer.
        let s = "bq-test-notify";
        let front = register(s, CAP, "r").unwrap();
        let behind = register(s, CAP, "r").unwrap();
        assert!(!behind.is_front());

        let wake = behind.wake_handle();
        let notified = wake.notified();
        tokio::pin!(notified);
        // Arm the waiter before signalling (Notify only releases armed waiters).
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut notified)
                .await
                .is_err(),
            "nothing has happened yet"
        );

        drop(front); // promotes `behind` and wakes the lane
        tokio::time::timeout(std::time::Duration::from_millis(500), &mut notified)
            .await
            .expect("ticket departure must wake the lane");
        assert!(behind.is_front());
    }

    #[tokio::test]
    async fn notify_slot_free_wakes_the_front_waiter() {
        let s = "bq-test-notify-slot";
        let front = register(s, CAP, "r").unwrap();
        let wake = front.wake_handle();
        let notified = wake.notified();
        tokio::pin!(notified);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut notified)
                .await
                .is_err()
        );

        notify_slot_free(s);
        tokio::time::timeout(std::time::Duration::from_millis(500), &mut notified)
            .await
            .expect("slot-free signal must wake the lane");
    }

    #[test]
    fn notify_slot_free_on_an_unknown_session_is_a_no_op() {
        notify_slot_free("bq-test-notify-unknown");
    }

    /// The third wake edge. A steer refused for backpressure is NOT waiting for
    /// the run slot — its target has to keep running for the steer to mean
    /// anything — so neither slot-side edge fires for it and it used to wait out
    /// `wake_fallback_secs` (30 s), not the burst.
    #[tokio::test]
    async fn a_backpressure_deferred_waiter_is_woken_when_the_burst_drains() {
        let s = "bq-test-burst-drain";
        let front = register(s, CAP, "bq-drain-a").unwrap();
        let wake = front.wake_handle();
        let parked = wake.notified();
        tokio::pin!(parked);

        // Unflagged, this lane holds an ordinary `Queue` waiter: an assistant
        // turn cannot help it (only the slot can), so the edge must skip it
        // rather than turn every turn into a retry tick.
        notify_burst_drained(s);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut parked)
                .await
                .is_err(),
            "a lane with no backpressured waiter must not wake on a drained burst"
        );

        mark_awaiting_burst_drain(s, "bq-drain-a");
        notify_burst_drained(s);
        tokio::time::timeout(std::time::Duration::from_millis(500), &mut parked)
            .await
            .expect("a drained burst must wake the steer it deferred");
    }

    /// A stop already woke its waiters and told them to abandon the message;
    /// a later drain has nothing to offer them, and the lane it leaves behind
    /// must not keep waking on every assistant turn until the guards drop.
    #[tokio::test]
    async fn a_cancelled_waiter_does_not_keep_the_drain_edge_firing() {
        let s = "bq-test-burst-drain-cancelled";
        let front = register(s, CAP, "bq-drain-cancelled").unwrap();
        mark_awaiting_burst_drain(s, "bq-drain-cancelled");
        assert_eq!(purge(s), 1);

        let wake = front.wake_handle();
        let parked = wake.notified();
        tokio::pin!(parked);
        notify_burst_drained(s);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut parked)
                .await
                .is_err(),
            "an abandoned message is not waiting for the burst any more"
        );
    }

    #[test]
    fn marking_a_run_that_never_queued_is_a_no_op() {
        // Loop ticks, goal continuations, delegated children and the
        // OpenAI-compat surface reach the engine without a ticket.
        mark_awaiting_burst_drain("bq-test-mark-unknown-session", "run-x");
        notify_burst_drained("bq-test-mark-unknown-session");

        let s = "bq-test-mark-unknown-run";
        let held = register(s, CAP, "bq-mark-a").unwrap();
        mark_awaiting_burst_drain(s, "some-other-run");
        assert!(
            held.is_front(),
            "an unrelated mark must not disturb the lane"
        );
        assert_eq!(purge(s), 1, "and must not silently drop the ticket");
    }

    /// The durable half of `RunQueued`. A client that attaches mid-wait never saw
    /// the frame — it fired before the socket existed — so the snapshot it
    /// already fetches has to carry the same fact.
    #[test]
    fn pending_for_lists_live_waiters_in_lane_order() {
        // Process-global run-id namespace — see the comment on
        // `cancel_queued_run_targets_exactly_one_ticket`.
        let s = "sess-pending";
        let a = register(s, CAP, "pending-lane-a").expect("a");
        let b = register(s, CAP, "pending-lane-b").expect("b");
        let c = register(s, CAP, "pending-lane-c").expect("c");

        let pending = pending_for(s);
        assert_eq!(
            pending
                .iter()
                .map(|p| (p.run_id.as_str(), p.ahead))
                .collect::<Vec<_>>(),
            vec![
                ("pending-lane-a", 0),
                ("pending-lane-b", 1),
                ("pending-lane-c", 2)
            ]
        );

        assert!(cancel_queued_run("pending-lane-b"));
        let pending = pending_for(s);
        assert_eq!(
            pending
                .iter()
                .map(|p| (p.run_id.as_str(), p.ahead))
                .collect::<Vec<_>>(),
            vec![("pending-lane-a", 0), ("pending-lane-c", 1)],
            "a cancelled waiter is neither listed nor counted"
        );

        assert!(pending_for("sess-that-never-existed").is_empty());
        drop((a, b, c));
    }
}
