//! Exec approval manager for handling approval requests and decisions.
//!
//! Provides async approval flow with timeout and event broadcasting.

use crate::gateway::i18n::Locale;
use crate::sandbox::exec_approval::budget::{self, ReplyTime};
use crate::sync_primitives::{Arc, RwLock};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tracing::{debug, error, warn};

/// Wall-clock time in milliseconds since the Unix epoch, with a pre-epoch
/// detector that fires `error!` once per process.
///
/// A pre-epoch wall clock (NTP misconfig, VM resume from suspend, manual
/// clock rollback) collapses every approval timestamp to 0: every card is
/// stamped "born 1970" and either auto-expires (`0 < created_at`) or
/// auto-lives forever, depending on direction. The expiry math is
/// deliberately wall-clock here (the field is on the wire — see
/// `ExecApprovalRecord::expires_at_ms`), so the only safe posture is to
/// surface the problem loudly; silent fallback to 0 makes the worst class
/// of bug invisible.
fn now_ms_or_warn() -> u64 {
    static PRE_EPOCH_LOGGED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_millis() as u64,
        Err(_) => {
            if !PRE_EPOCH_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                error!(
                    "wall clock reads pre-Unix-epoch; approval timestamps will \
                     collapse to 0 until the clock is corrected (NTP, VM resume, \
                     or manual rollback)"
                );
            }
            0
        }
    }
}

use super::decision::ExecApprovalRequest;
use super::socket::ApprovalDecisionType;

/// Default timeout for approval requests (2 minutes)
pub const DEFAULT_APPROVAL_TIMEOUT_MS: u64 = 120_000;

/// The no-expiry sentinel for [`ExecApprovalRecord::expires_at_ms`]: the card
/// waits forever. Ruled 2026-08-28 (verbatim: "不要使用超时，应该使用通知+永
/// 久等待") — an attended approval notifies and parks until answered. The
/// banner/card IS the persistent notification; the wait has no deadline.
/// Unattended turns never get this value: see
/// [`crate::approval::approval_timeout_for_current_turn`].
pub const NO_APPROVAL_TIMEOUT: u64 = 0;

/// Record of an approval request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecApprovalRecord {
    /// Local delivery context only. Old records and the wire format stay unchanged.
    #[serde(skip)]
    pub(crate) delivery_locale: Option<Locale>,
    /// Unique request ID
    pub id: String,
    /// Full command string
    pub command: String,
    /// Working directory
    pub cwd: Option<String>,
    /// Agent ID
    pub agent_id: String,
    /// Session key
    pub session_key: String,
    /// Primary executable
    pub executable: String,
    /// Resolved executable path
    pub resolved_path: Option<String>,
    /// Creation timestamp (Unix ms)
    pub created_at_ms: u64,
    /// Expiration timestamp (Unix ms)
    pub expires_at_ms: u64,
    /// Why approval was requested (escalation / confirmation context),
    /// surfaced to resolving UIs. Absent on records persisted before this
    /// field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Harness tool-call id (`ToolStart.tool_id`) this approval gates. Lets a
    /// client key `tool_id → approval` instead of pairing by position against
    /// an unordered pending map — which mis-renders the card under the wrong
    /// tool as soon as two tool calls run concurrently. `None` for approvals
    /// raised outside tool dispatch (cluster node approvals, raw exec commands).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Free-text reason the human attached to a denial (`/deny <reason>` from
    /// a channel, or the `reason` field on `exec.approval.resolve`). Relayed
    /// to the model through [`ResolvedDecision`] so it can change approach
    /// instead of blindly retrying. Only ever set on a `Deny`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deny_reason: Option<String>,
    /// Raw channel user id of the human whose message triggered this approval
    /// (the "originator"). Set only for channel-originated runs. The channel
    /// button-callback gate (`ManagerCallbackSink::handle_callback`) refuses a
    /// resolution from anyone but this user, closing the group-chat bypass where
    /// any paired member could approve another member's action. Absent on
    /// records persisted before this field existed and on non-channel approvals
    /// — both skip the gate (best-effort, preserving prior behaviour).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub originator_user_id: Option<String>,
    /// Session-grant identity of the approved action
    /// ([`crate::sandbox::exec_approval::grant_fingerprint`]). When a
    /// session-wide answer — a standing grant, or a refusal — lands on one
    /// record, the manager cascades it to every OTHER live pending record in
    /// the same session carrying the same key: the concurrent-subagent case,
    /// where identical calls each parked their own card before the user
    /// answered the first. `None` (no action identity: cluster node approvals,
    /// bare escalations) never cascades.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_key: Option<String>,
    /// This card is an **operator-tier escalation**: it was raised BECAUSE the
    /// requester is not allowed to make this decision, so it belongs to the
    /// operator and not to the session that triggered it. `session_key` above
    /// still names that session — the manager needs it for the session-grant
    /// cascade and for session-scoped cleanup — which is exactly why the fact
    /// "who may answer this" cannot be derived from it and has to ride on the
    /// record instead.
    ///
    /// Consumed by `handlers::exec_approvals::approval_addressable_by_caller`.
    /// Absent on records persisted before this field existed, and `false` for
    /// every other requester — both mean "owner-scoped", the prior behaviour.
    #[serde(default)]
    pub operator_only: bool,
    /// Set before registration. A missing live card must keep legacy callers out.
    #[serde(skip)]
    pub(crate) guided_attempt: Option<uuid::Uuid>,
    /// The decision tiers this card was raised with
    /// ([`crate::exec::allowed_decisions::for_confirm_gate`]). Renderers draw
    /// from it; [`ExecApprovalManager::resolve_with_reason`] **enforces** it, so
    /// an `allow-always` posted straight at `exec.approval.resolve` for a card
    /// that never offered the tier is narrowed to a session grant.
    ///
    /// The serde default is deliberately the SESSION ceiling, not
    /// [`crate::exec::allowed_decisions::full_set`]: a record persisted before
    /// this field existed must not be readable as permission to create a
    /// permanent grant. A missing field may narrow; it may never widen.
    #[serde(default = "crate::exec::allowed_decisions::session_max")]
    pub allowed_decisions: Vec<ApprovalDecisionType>,
}

impl ExecApprovalRecord {
    /// Create from `ExecApprovalRequest`
    #[must_use]
    pub fn from_request(request: &ExecApprovalRequest, timeout_ms: u64) -> Self {
        let now = now_ms_or_warn();

        let executable = request
            .analysis
            .segments
            .first()
            .and_then(|s| s.resolution.as_ref())
            .map(|r| r.executable_name.clone())
            .unwrap_or_default();

        let resolved_path = request
            .analysis
            .segments
            .first()
            .and_then(|s| s.resolution.as_ref())
            .and_then(|r| r.resolved_path.as_ref())
            .map(|p| p.to_string_lossy().to_string());

        Self {
            delivery_locale: crate::gateway::i18n::current_delivery_locale(),
            id: request.id.clone(),
            command: request.command.clone(),
            cwd: request.cwd.clone(),
            agent_id: request.agent_id.clone(),
            session_key: request.session_key.clone(),
            executable,
            resolved_path,
            created_at_ms: now,
            // `NO_APPROVAL_TIMEOUT` (0) is a SENTINEL, not a duration:
            // `now + 0` would stamp "expires immediately", and the first
            // sweep would retire the card as a silent timeout — the exact
            // failure the no-timeout ruling exists to remove. Map it to the
            // no-expiry `expires_at_ms == 0` instead.
            expires_at_ms: if timeout_ms == NO_APPROVAL_TIMEOUT {
                0
            } else {
                now.saturating_add(timeout_ms)
            },
            reason: request.reason.clone(),
            // Ambient, not a request field: the requester receives an
            // `ApprovalAction` (redacted tool name, summary, cwd, analysis,
            // reason) but no per-call id. The identity is scoped at the
            // tool-dispatch chokepoint that raised the gate.
            tool_call_id: crate::approval::current_tool_call_id(),
            deny_reason: None,
            originator_user_id: request.originator_user_id.clone(),
            grant_key: request.grant_key.clone(),
            // Owner-scoped by default. The one requester that raises cards on
            // the operator's behalf stamps this to `true` on the record it gets
            // back, before `register_pending` publishes it.
            operator_only: false,
            guided_attempt: None,
            allowed_decisions: request.offered_decisions(),
        }
    }

    /// Standalone records and independent operator-once registrations keep
    /// their wire expiry. The latter also check the caller deadline on use.
    #[must_use]
    pub(crate) fn is_expired(&self) -> bool {
        self.expires_at_ms != 0 && now_ms_or_warn() >= self.expires_at_ms
    }
}

/// What [`ExecApprovalManager::await_registered`] resolves to: the decision
/// (`None` = timed out / channel closed) plus any free-text reason the human
/// attached to a denial (`/deny <reason>` or the RPC `reason` field). The
/// reason is what turns a bare "denied" into something the model can act on.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ResolvedDecision {
    pub decision: Option<ApprovalDecisionType>,
    pub deny_reason: Option<String>,
}

/// Receiver bound to the exact registration that created it. Private fields
/// prevent a caller from attaching a different generation to a raw receiver.
/// A refused duplicate has no token and can never clean up a pending entry.
pub struct RegisteredApprovalReceiver {
    receiver: oneshot::Receiver<Option<ApprovalDecisionType>>,
    generation: Option<Arc<ReplyTime>>,
    cleanup: Option<PendingRegistration>,
    deadline: Option<tokio::time::Instant>,
}

struct PendingRegistration {
    pending: Arc<RwLock<HashMap<String, PendingEntry>>>,
    id: String,
    generation: Arc<ReplyTime>,
    armed: bool,
}

impl Drop for PendingRegistration {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut pending = self.pending.write().unwrap_or_else(|e| e.into_inner());
        if pending
            .get(&self.id)
            .is_some_and(|entry| Arc::ptr_eq(&entry.generation, &self.generation))
        {
            pending.remove(&self.id);
        }
    }
}

/// Test-only affordance: a non-blocking peek at the registration channel so
/// a test can assert that NO decision has been delivered yet. Production code
/// awaits the receiver, so a public poll would be an unused API surface.
#[cfg(test)]
impl RegisteredApprovalReceiver {
    pub fn try_recv(
        &mut self,
    ) -> Result<Option<ApprovalDecisionType>, oneshot::error::TryRecvError> {
        self.receiver.try_recv()
    }
}

impl RegisteredApprovalReceiver {
    pub(crate) fn reply_timing(&self) -> Option<(Arc<ReplyTime>, Option<tokio::time::Instant>)> {
        Some((self.generation.clone()?, self.deadline))
    }
}

impl Future for RegisteredApprovalReceiver {
    type Output = Result<Option<ApprovalDecisionType>, oneshot::error::RecvError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        match Pin::new(&mut this.receiver).poll(cx) {
            Poll::Pending => {
                // Publication commits before the wake-up. At the command
                // deadline the receiver may get just this one final poll.
                match this.generation.as_ref().and_then(|stamp| stamp.get()) {
                    Some((_, decision)) => Poll::Ready(Ok(*decision)),
                    None => Poll::Pending,
                }
            }
            ready => ready,
        }
    }
}

/// Internal pending entry with channel
struct PendingEntry {
    record: ExecApprovalRecord,
    sender: Option<oneshot::Sender<Option<ApprovalDecisionType>>>,
    /// Preserve insertion order even when the Tokio clock is paused.
    created_at: Instant,
    delivery_deadline: Option<tokio::time::Instant>,
    deadline: Option<tokio::time::Instant>,
    /// Independent operator approvals reject unoffered decisions instead of
    /// downgrading them. Ordinary approvals retain their scope-clamping rule.
    operator_once: bool,
    /// Allocation identity captured under the registration lock. An old guard
    /// cannot own a later registration just because it reused the same id.
    generation: Arc<ReplyTime>,
}

/// Exact-registration cleanup for the independent operator approval only.
/// Kept alive through notification and waiting, including future drop.
/// Removal never stamps a denial or cascades to any sibling card.
pub(crate) struct OperatorApprovalRegistration<'a> {
    manager: &'a ExecApprovalManager,
    id: String,
    generation: Arc<ReplyTime>,
}

impl OperatorApprovalRegistration<'_> {
    /// Wait only when the receiver belongs to this guard's registration.
    /// Cleanup then uses the receiver's captured token, as for ordinary cards.
    pub(crate) async fn wait(
        &self,
        rx: RegisteredApprovalReceiver,
        timeout: Option<Duration>,
    ) -> ResolvedDecision {
        if !rx
            .generation
            .as_ref()
            .is_some_and(|generation| Arc::ptr_eq(generation, &self.generation))
        {
            return ResolvedDecision::default();
        }
        self.manager
            .await_registered(self.id.clone(), rx, timeout)
            .await
    }
}

impl Drop for OperatorApprovalRegistration<'_> {
    fn drop(&mut self) {
        let mut pending = self
            .manager
            .pending
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if pending
            .get(&self.id)
            .is_some_and(|entry| Arc::ptr_eq(&entry.generation, &self.generation))
        {
            pending.remove(&self.id);
        }
    }
}

impl PendingEntry {
    fn complete(&mut self, decision: Option<ApprovalDecisionType>) {
        if let Some(sender) = self.sender.take() {
            let _ = self.generation.set((tokio::time::Instant::now(), decision));
            let _ = sender.send(decision);
        }
    }

    /// Shared boundary for owner text replies, originator metadata and channel
    /// callbacks. The internal independent flag and legacy wire flag both count.
    fn is_operator_only(&self) -> bool {
        self.operator_once || self.record.operator_only
    }

    fn accepts_decision(&self, decision: ApprovalDecisionType) -> bool {
        !self.operator_once || self.record.allowed_decisions.contains(&decision)
    }

    fn is_expired(&self, now: tokio::time::Instant) -> bool {
        if self.operator_once {
            return self.record.is_expired();
        }
        self.deadline.is_some_and(|deadline| now >= deadline)
            || self
                .delivery_deadline
                .is_some_and(|deadline| now >= deadline)
    }

    /// Whether a waiter is still parked on this entry.
    ///
    /// A CLOSED oneshot receiver proves nobody is waiting: the only holder is
    /// the `await_registered` future, so a closed channel means that future was
    /// dropped — a cancelled run, an expired run deadline, or a per-call
    /// tool-budget overrun in the confirm gate. Such an entry is a zombie: it
    /// can never be delivered to, yet it is OLDER than any live card and would
    /// win `resolve_for_session`'s FIFO, absorbing the user's `/approve` while
    /// the real card silently times out. Mirrors
    /// [`crate::clarification::session::PendingEntry::is_live`].
    fn is_live(&self) -> bool {
        !self.is_expired(tokio::time::Instant::now())
            && self.sender.as_ref().is_some_and(|s| !s.is_closed())
    }
}

/// Zero also represents the no-expiry sentinel on the wire.
fn remaining_ms(entry: &PendingEntry, now: tokio::time::Instant) -> u64 {
    entry.deadline.map_or(0, |deadline| {
        deadline.saturating_duration_since(now).as_millis() as u64
    })
}

/// Pending approval info for external access
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingApproval {
    pub record: ExecApprovalRecord,
    pub remaining_ms: u64,
}

/// Manager for exec approval requests
///
/// Handles the lifecycle of approval requests:
/// 1. Create request and wait for decision
/// 2. Resolve with user decision
///
/// Purely in-memory: a granted approval lives for one execution
/// (`AllowOnce`), for the session (`AllowSession`) or until revoked
/// (`AllowAlways`) — the last two remembered by
/// [`crate::sandbox::exec_approval::grants`], which is also where the
/// persistent tier is written. Nothing *here* persists.
/// Outcome of a session-addressed (id-less) approval reply — see
/// [`ExecApprovalManager::resolve_for_session`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionResolveOutcome {
    /// Applied to the addressed entry. Carries the EFFECTIVE decision (post
    /// clamp — a legacy `AllowAlways` narrows to `AllowSession`) and the
    /// resolved action's display line, so the confirmation reply can echo
    /// WHAT was approved instead of a bare "Approved."
    Resolved {
        decision: ApprovalDecisionType,
        summary: String,
    },
    /// Nothing live is pending for this session.
    NothingPending,
    /// Several cards are live and the reply named none of them (or named an
    /// out-of-range index). Oldest-first `(1-based index, display line)`
    /// listing for an indexed retry — nothing was resolved.
    Ambiguous(Vec<(usize, String)>),
}

/// Which cards a cascade decision may release.
///
/// `Any` is the operator path: an operator's answer stands for the session,
/// so every identical card is released with it. `Originator` is the member
/// path: a member's answer covers only the cards the SAME originator raised,
/// so answering your own card in a group chat never releases a card another
/// member raised — the group-chat approval bypass (a member's click on their
/// own card used to resolve every identical card in the session, including
/// the ones other members raised).
enum CascadeOriginScope {
    Any,
    Originator(Option<String>),
}

/// Outcome of the by-id locked resolution — the ONE place that says what a
/// resolution attempt did.
///
/// The channel-callback path needs the REASON (a refusal the user can read),
/// so the locked path reports it instead of a bare `false`; the RPC paths
/// only need "did it apply".
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ApprovalResolveOutcome {
    /// Applied to the addressed entry. Carries the EFFECTIVE decision (post
    /// clamp — a legacy `AllowAlways` narrows to `AllowSession`), so the
    /// caller confirms WHAT was approved instead of echoing the request.
    Resolved { decision: ApprovalDecisionType },
    /// Nothing is pending under this id.
    NotFound,
    /// The card is an operator approval: a channel button never answers one.
    OperatorOnly,
    /// The card recorded NO originator: only the operator path may answer it.
    NoOriginator,
    /// The card was raised by ANOTHER user: a channel button answers only the
    /// card its own author raised.
    WrongOriginator,
    /// The card is no longer live (already resolved, expired, or abandoned).
    NotLive,
    /// The decision is not one the card was offered.
    NotOffered,
}

/// WHO may answer a card on a resolution path.
///
/// The paths differ in exactly two things: whether the operator-only
/// exclusion applies, and whether the answering user must be the card's
/// ORIGINATOR. Naming both in one enum keeps the whole decision at ONE
/// place — under the lock that performs the resolution — so a card cannot be
/// replaced between the check and the write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResolutionAuthority<'a> {
    /// The operator path: whoever reaches the operator RPC may answer any
    /// live card.
    Operator,
    /// The member RPC path: the operator-only exclusion applies (a card the
    /// operator reserved for themselves is not a member's to answer), but the
    /// originator is NOT checked here — that path resolves ownership through
    /// the session the card belongs to, not through the record.
    Member,
    /// The channel-callback path: only the named user may answer, and only a
    /// card that recorded them as its originator.
    ChannelUser(&'a str),
}

impl ResolutionAuthority<'_> {
    /// Whether the operator-only exclusion applies on this path.
    fn excludes_operator_only(self) -> bool {
        !matches!(self, Self::Operator)
    }
}

pub struct ExecApprovalManager {
    pending: Arc<RwLock<HashMap<String, PendingEntry>>>,
    /// Per-session snapshot of the last [`SessionResolveOutcome::Ambiguous`]
    /// listing SHOWN — the only thing a positional `/approve <n>` may address.
    /// Binding indices to the live list instead would race: resolve card 1,
    /// have a NEW card arrive, and a still-in-range `/approve 2` lands on the
    /// newcomer the user never read. Refreshed on every listing; an index
    /// whose snapshot entry is gone (or with no snapshot at all) re-lists
    /// instead of guessing. Lock order: `pending` first, then this — always.
    session_listings: RwLock<HashMap<String, Vec<String>>>,
}

impl ExecApprovalManager {
    /// Create new manager
    #[must_use]
    pub fn new() -> Self {
        Self {
            pending: Arc::new(RwLock::new(HashMap::new())),
            session_listings: RwLock::new(HashMap::new()),
        }
    }

    /// Create approval request and return record (does not wait)
    ///
    /// # Arguments
    ///
    /// * `request` - The approval request
    /// * `timeout_ms` - Timeout in milliseconds
    ///
    /// # Returns
    ///
    /// The approval record
    ///
    /// # Why a failed analysis does not abort the card
    ///
    /// `request.analysis.ok` can be `false` here: the parser refuses
    /// redirection, subshells, background jobs and newlines, so a benign but
    /// unparseable command (`echo hi > out.txt`) arrives with a failed
    /// analysis, and no upstream caller checks the flag. A failed analysis is
    /// not a decision — refusing to raise the card would deny the command on
    /// the parser's say-so, while the gate that stopped it already decided
    /// the command needs a human. So the card is still raised and the human
    /// still decides, exactly as in release builds; the failed analysis is
    /// logged so the condition is visible instead of silent.
    pub fn create(&self, request: &ExecApprovalRequest, timeout_ms: u64) -> ExecApprovalRecord {
        let record = ExecApprovalRecord::from_request(request, timeout_ms);
        if !request.analysis.ok {
            warn!(
                id = %record.id,
                reason = ?request.analysis.reason,
                "ExecApprovalManager::create called with a failed analysis — the card is still \
                 raised and the human decides",
            );
        }
        debug!(id = %record.id, command = %record.command, "Created approval request");
        record
    }

    /// Register `record` as pending and return its id + receiver + remaining
    /// timeout — WITHOUT awaiting.
    ///
    /// Synchronous: the entry is in `pending` (and thus resolvable via
    /// [`Self::resolve`]) the instant this returns. Callers that publish a
    /// notification about the pending approval should call this FIRST, then
    /// publish, then [`Self::await_registered`] — so a fast resolver cannot
    /// race ahead of registration (resolve-before-register → spurious timeout).
    /// A duplicate id is rejected with a closed receiver (a non-decision),
    /// leaving the original entry intact instead of overwriting or panicking.
    #[must_use]
    pub fn register_pending(
        &self,
        record: ExecApprovalRecord,
    ) -> (String, RegisteredApprovalReceiver, Option<Duration>) {
        let (id, rx, timeout, _) = self.register_pending_inner(record, false, None);
        (id, rx, timeout)
    }

    /// Register an independent, strictly single-use operator approval. The
    /// returned guard unregisters this exact generation on every exit, even
    /// if the caller is dropped before waiting. A duplicate id returns `None`
    /// without replacing its entry. Wait via the guard to verify its receiver.
    /// Clear the grant key to isolate BOTH incoming and outgoing cascades.
    #[must_use]
    pub(crate) fn register_operator_once(
        &self,
        mut record: ExecApprovalRecord,
    ) -> Option<(
        String,
        RegisteredApprovalReceiver,
        Option<Duration>,
        OperatorApprovalRegistration<'_>,
    )> {
        record.operator_only = true;
        record.allowed_decisions = crate::exec::allowed_decisions::once_only();
        record.grant_key = None;
        let (id, rx, timeout, generation) = self.register_pending_inner(record, true, None);
        let guard = OperatorApprovalRegistration {
            manager: self,
            id: id.clone(),
            generation: generation?,
        };
        Some((id, rx, timeout, guard))
    }

    pub(crate) fn register_delivery(
        &self,
        record: ExecApprovalRecord,
    ) -> (String, RegisteredApprovalReceiver, Option<Duration>) {
        let (id, rx, timeout, _) = self.register_pending_inner(record, false, budget::deadline());
        (id, rx, timeout)
    }

    // Serialize a transport result against resolution. A failed send can only
    // withdraw an unanswered generation. An accepted answer always wins.
    pub(crate) fn finish_delivery(
        &self,
        id: &str,
        generation: &Arc<ReplyTime>,
        sent: bool,
    ) -> bool {
        let mut pending = self.pending.write().unwrap_or_else(|e| e.into_inner());
        if generation.get().is_some() {
            return true;
        }
        let Some(entry) = pending
            .get_mut(id)
            .filter(|e| Arc::ptr_eq(&e.generation, generation))
        else {
            return false;
        };
        if sent && entry.is_live() {
            entry.delivery_deadline = None;
            true
        } else {
            pending.remove(id);
            false
        }
    }

    fn register_pending_inner(
        &self,
        record: ExecApprovalRecord,
        operator_once: bool,
        delivery_deadline: Option<tokio::time::Instant>,
    ) -> (
        String,
        RegisteredApprovalReceiver,
        Option<Duration>,
        Option<Arc<ReplyTime>>,
    ) {
        // Use remaining time from now, not the full original timeout window.
        // This prevents granting a full timeout if the wait begins long after
        // the record was created. `expires_at_ms == 0` is the no-expiry
        // sentinel: the caller waits indefinitely (notify + wait, ruled
        // 2026-08-28).
        let registered = tokio::time::Instant::now();
        let now_ms = now_ms_or_warn();
        let timeout = if record.expires_at_ms == 0 {
            None
        } else {
            let remaining_ms = record.expires_at_ms.saturating_sub(now_ms);
            Some(Duration::from_millis(remaining_ms))
        };

        // Lock acquisition and prompt delivery consume the same card lifetime.
        let deadline = timeout.map(|t| registered.checked_add(t).unwrap_or(registered));
        let (tx, rx) = oneshot::channel();
        let id = record.id.clone();

        // Opportunistic sweep performed under the same write lock as insertion:
        // a waiter whose future was dropped (aborted agent run) never reaches
        // `await_registered`'s removal, so its entry would otherwise linger forever.
        // Sweep unanswered expired cards without discarding a queued reply.
        let generation = {
            let mut pending = self.pending.write().unwrap_or_else(|e| e.into_inner());
            Self::cleanup_expired_locked(&mut pending, &self.session_listings);
            let duplicate = pending.contains_key(&id);
            if duplicate || budget::expired() {
                // Check under the same lock as insertion, after the sweep:
                // a timed-out caller must never become visible to a resolver.
                // Preserve the original waiter. A closed receiver is the
                // existing API's non-decision failure signal, not a panic or
                // a new approval capability. The operator API returns None.
                if duplicate {
                    warn!(id = %id, "Duplicate approval id rejected; existing entry retained");
                }
                return (
                    id,
                    RegisteredApprovalReceiver {
                        receiver: rx,
                        generation: None,
                        cleanup: None,
                        deadline,
                    },
                    timeout,
                    None,
                );
            }
            let generation = Arc::new(ReplyTime::new());
            pending.insert(
                id.clone(),
                PendingEntry {
                    record,
                    sender: Some(tx),
                    created_at: Instant::now(),
                    delivery_deadline,
                    deadline,
                    operator_once,
                    generation: generation.clone(),
                },
            );
            generation
        };

        // Operator registrations are retired by their outer registration guard.
        let cleanup = (!operator_once).then(|| PendingRegistration {
            pending: self.pending.clone(),
            id: id.clone(),
            generation: generation.clone(),
            armed: true,
        });
        (
            id,
            RegisteredApprovalReceiver {
                receiver: rx,
                generation: Some(generation.clone()),
                cleanup,
                deadline,
            },
            timeout,
            Some(generation),
        )
    }

    /// Only trusted Core surfaces call this after delivery. The generic
    /// registration API cannot suspend a command on behalf of a requester.
    pub(crate) async fn await_human_reply(
        &self,
        id: String,
        rx: RegisteredApprovalReceiver,
        timeout: Option<Duration>,
    ) -> ResolvedDecision {
        let generation = rx.generation.clone();
        let deadline = rx.deadline;
        let wait = self.await_registered(id, rx, timeout);
        match generation {
            Some(id) => budget::wait_for_reply(&id, deadline, wait).await,
            None => wait.await,
        }
    }

    /// Await a previously [`register_pending`](Self::register_pending)ed
    /// approval, removing only its matching registration on resolution or timeout.
    /// Rejected receivers never remove or harvest another registration's reason.
    ///
    /// The denial reason (if the resolver attached one) is harvested from the
    /// removed entry here — the resolver stamps it on the record BEFORE waking
    /// the oneshot, so it is read atomically with the decision.
    pub async fn await_registered(
        &self,
        id: String,
        rx: RegisteredApprovalReceiver,
        timeout: Option<Duration>,
    ) -> ResolvedDecision {
        let generation = rx.generation.clone();
        // `None` = the no-expiry sentinel: wait indefinitely (notify + wait).
        let deadline = match (rx.deadline, timeout) {
            (Some(end), Some(t)) => Some(
                tokio::time::Instant::now()
                    .checked_add(t)
                    .unwrap_or(end)
                    .min(end),
            ),
            (end, None) => end,
            (None, Some(t)) => tokio::time::Instant::now().checked_add(t),
        };
        // Keep the receiver's cleanup guard alive until we can harvest the
        // reason. A directly awaited receiver still cleans up on drop.
        let mut rx = rx;
        let mut cleanup = rx.cleanup.take();
        let result = match deadline {
            Some(end) => tokio::time::timeout_at(end, rx).await,
            None => Ok(rx.await),
        };
        // Remove from pending, harvesting the record the resolver annotated.
        let deny_reason = {
            let mut pending = self.pending.write().unwrap_or_else(|e| e.into_inner());
            let owned = generation.as_ref().is_some_and(|generation| {
                pending
                    .get(&id)
                    .is_some_and(|entry| Arc::ptr_eq(&entry.generation, generation))
            });
            if owned {
                if let Some(cleanup) = cleanup.as_mut() {
                    cleanup.armed = false;
                }
                pending.remove(&id).and_then(|e| e.record.deny_reason)
            } else {
                None
            }
        };

        let decision = match result {
            Ok(Ok(decision)) => {
                debug!(id = %id, ?decision, "Approval resolved");
                decision
            }
            Ok(Err(_)) => {
                // Channel closed without decision
                debug!(id = %id, "Approval channel closed");
                None
            }
            Err(_) => {
                // Timeout
                debug!(id = %id, "Approval timed out");
                None
            }
        };
        ResolvedDecision {
            decision,
            deny_reason,
        }
    }

    /// Resolve an approval request with a decision
    ///
    /// # Arguments
    ///
    /// * `id` - Request ID
    /// * `decision` - The decision
    /// * `resolved_by` - Display name of resolver (optional)
    ///
    /// # Returns
    ///
    /// `true` if the request was found and resolved. A session-level grant
    /// additionally cascades to every other live pending record in the same
    /// session carrying the same `grant_key` — and so does a `Deny` (see
    /// `Self::cascade_to_identical_cards`); the return value only reports the
    /// addressed record.
    pub fn resolve(
        &self,
        id: &str,
        decision: ApprovalDecisionType,
        resolved_by: Option<String>,
    ) -> bool {
        self.resolve_with_reason(id, decision, resolved_by, None)
    }

    /// [`Self::resolve`] carrying an optional free-text denial reason, stamped
    /// onto the record BEFORE the waiter is woken so the awaiting requester
    /// reads it atomically with the decision. Stored only on a `Deny` — a
    /// reason on an approval means nothing and would only confuse the record.
    pub fn resolve_with_reason(
        &self,
        id: &str,
        decision: ApprovalDecisionType,
        resolved_by: Option<String>,
        deny_reason: Option<String>,
    ) -> bool {
        matches!(
            self.resolve_by_id(
                id,
                decision,
                resolved_by,
                deny_reason,
                ResolutionAuthority::Operator,
            )
            .0,
            ApprovalResolveOutcome::Resolved { .. }
        )
    }

    /// Owner-addressed RPC decisions use the same final operator exclusion,
    /// while retaining the ordinary free-text denial reason.
    pub(crate) fn resolve_for_channel_with_reason(
        &self,
        id: &str,
        decision: ApprovalDecisionType,
        resolved_by: Option<String>,
        deny_reason: Option<String>,
    ) -> bool {
        matches!(
            self.resolve_by_id(
                id,
                decision,
                resolved_by,
                deny_reason,
                ResolutionAuthority::Member,
            )
            .0,
            ApprovalResolveOutcome::Resolved { .. }
        )
    }

    /// Resolve an approval from a CHANNEL CALLBACK.
    ///
    /// The answering user must be the one who raised the card, and the check
    /// happens under the SAME lock as the resolution: the callback then
    /// answers the card it was checked against, never a card that replaced it
    /// while the callback was in flight (an approval id is reusable once the
    /// old card is resolved).
    ///
    /// The outcome replaces a bare `true`/`false` so the caller can tell the
    /// user WHY the card was refused, and so a resolution reports the
    /// EFFECTIVE (post-clamp) decision the manager actually applied.
    pub(crate) fn resolve_for_channel(
        &self,
        id: &str,
        decision: ApprovalDecisionType,
        channel_user: &str,
    ) -> (ApprovalResolveOutcome, Option<Locale>) {
        self.resolve_by_id(
            id,
            decision,
            Some(channel_user.to_string()),
            None,
            ResolutionAuthority::ChannelUser(channel_user),
        )
    }

    fn resolve_by_id(
        &self,
        id: &str,
        decision: ApprovalDecisionType,
        resolved_by: Option<String>,
        deny_reason: Option<String>,
        authority: ResolutionAuthority<'_>,
    ) -> (ApprovalResolveOutcome, Option<Locale>) {
        let mut pending = self.pending.write().unwrap_or_else(|e| e.into_inner());

        let Some(entry) = pending.get_mut(id) else {
            warn!(id = %id, "Approval not found or already resolved");
            return (ApprovalResolveOutcome::NotFound, None);
        };
        // Capture the locale under the same lock as authorization and resolution.
        // The id can be reused immediately after this decision.
        let locale = entry.record.delivery_locale;
        if authority.excludes_operator_only() && entry.is_operator_only() {
            return (ApprovalResolveOutcome::OperatorOnly, locale);
        }
        // Liveness is the honest signal, exactly as the clarification twin
        // enforces it ([`crate::clarification::session::ClarificationManager::resolve`]):
        // a dead entry is one already resolved (`sender` taken), past its
        // deadline, OR abandoned (receiver dropped by a cancelled run). Any
        // of these makes the decision reach nobody — reporting `true` here
        // is what lets a Telegram button callback / `exec.approval.resolve`
        // reply "✅ Allowed" for an approval that was never delivered. The
        // FIFO `resolve_for_session` path already filters on `is_live`; the
        // by-id path must too, or the two disagree on the same registry.
        if !entry.is_live() {
            warn!(id = %id, "Approval already resolved, expired, or abandoned");
            return (ApprovalResolveOutcome::NotLive, locale);
        }

        // The ORIGINATOR gate, under this same lock: a channel button may
        // answer only the card its own author raised, and the card that is
        // CHECKED must be the card that is RESOLVED. Checking it outside the
        // lock — as the callback sink used to, against its own snapshot —
        // leaves a window in which the id is reused for another user's card:
        // the callback then answers a card its author never saw. A card with
        // NO originator is refused as well; only the operator path answers
        // one (see `ApprovalResolveOutcome::NoOriginator`).
        if let ResolutionAuthority::ChannelUser(user) = authority {
            let Some(originator) = entry.record.originator_user_id.as_deref() else {
                return (ApprovalResolveOutcome::NoOriginator, locale);
            };
            if originator != user {
                return (ApprovalResolveOutcome::WrongOriginator, locale);
            }
        }

        // An independent operator decision must be the actual offered value,
        // not a wider wire decision that ordinary cards narrow to AllowOnce.
        if !entry.accepts_decision(decision) {
            return (ApprovalResolveOutcome::NotOffered, locale);
        }

        // Enforced against the set THIS card was raised with, not a global
        // rule: that is what makes "the Panel does not draw the button" stop
        // being the control (an `allow-always` posted straight at
        // `exec.approval.resolve` was always accepted on the wire).
        let decision = Self::clamp_decision(decision, &entry.record.allowed_decisions);
        Self::resolve_entry(entry, decision, deny_reason.clone());
        debug!(id = %id, ?decision, "Resolved approval");

        let cascade = pending.get(id).map(|e| {
            (
                e.record.session_key.clone(),
                e.record.grant_key.clone(),
                e.record.originator_user_id.clone(),
            )
        });
        // R1 audit hook (T1.1): every successful resolution leaves an
        // `AuthorityChange` row in the global audit log so the post-incident
        // question "who allowed what, when" no longer requires a
        // stdout-grep. We capture the command-shape and session id from
        // the resolved entry before any cascade clobbers the lock; the
        // block is best-effort (no audit log installed is not an error).
        let audit_snapshot = pending.get(id).map(|e| {
            // Only the new independent operator-once path is redacted here.
            // Its command is private resolving-UI context, not audit content;
            // a prefix/bounded summary would still leak target and body.
            let command = if e.operator_once {
                format!("action operator once approval id={id}")
            } else {
                e.record.command.clone()
            };
            (command, e.record.session_key.clone())
        });
        // Preserve the attribution for the audit row's `actor_user`.
        let resolved_by_for_audit = resolved_by.clone();
        if let Some((session_key, grant_key, originator)) = cascade {
            // A member's answer (the channel/member paths,
            // `excludes_operator_only`) releases only the cards the SAME
            // originator raised; an operator's answer stands for the whole
            // session.
            let scope = if authority.excludes_operator_only() {
                CascadeOriginScope::Originator(originator)
            } else {
                CascadeOriginScope::Any
            };
            Self::cascade_to_identical_cards(
                &mut pending,
                id,
                &session_key,
                grant_key.as_deref(),
                &scope,
                decision,
                deny_reason,
            );
        }
        if let Some((command, session_key)) = audit_snapshot {
            // R2 D2: route through the discord-side helper so the audit
            // row's `(event_type, severity, detail)` triple matches what
            // the rest of the discord path produces. The helper is async;
            // `tokio::spawn` keeps the sync resolve path off the audit
            // dispatch's critical section (matching the inline pattern
            // that lived here in R1).
            //
            // The `global().is_some()` guard mirrors the R1 inline: the
            // helper is a no-op without an installed audit log, and
            // `tokio::spawn` requires a runtime context — tests with no
            // audit log installed are the common case and must not panic
            // trying to spawn.
            //
            // The runtime guard is the OTHER half of that promise: the audit
            // log says the audit hook is wanted, not that a Tokio reactor is
            // on this thread. `resolve`/`resolve_with_reason` are synchronous
            // `pub` functions, so a sync caller with the audit log installed
            // would panic with "there is no reactor running" inside a
            // security-boundary resolve path. Every production caller today
            // is async, but the guard is one condition.
            if crate::security::audit::global().is_some()
                && tokio::runtime::Handle::try_current().is_ok()
            {
                let label = match decision {
                    ApprovalDecisionType::AllowOnce => "allow_once",
                    ApprovalDecisionType::AllowSession => "allow_session",
                    ApprovalDecisionType::AllowAlways => "allow_always",
                    ApprovalDecisionType::Deny => "deny",
                };
                let actor = resolved_by_for_audit;
                let session = Some(session_key);
                let cmd = command;
                tokio::spawn(async move {
                    crate::gateway::interfaces::discord::security::audit_hooks::record_approval_resolved(
                        actor,
                        session,
                        label,
                        &cmd,
                    )
                    .await;
                });
            }
        }
        (ApprovalResolveOutcome::Resolved { decision }, locale)
    }

    /// Record a denial reason on a LIVE entry and wake its waiter. The one
    /// internal path every resolution takes — by-id, by-session, and the
    /// session-grant cascade — so a cascaded record is indistinguishable from
    /// a manually resolved one and [`Self::await_registered`] harvests the
    /// denial reason the same way.
    fn resolve_entry(
        entry: &mut PendingEntry,
        decision: ApprovalDecisionType,
        deny_reason: Option<String>,
    ) {
        if decision == ApprovalDecisionType::Deny {
            entry.record.deny_reason = deny_reason;
        }

        // Callers proved the receiver is still open under this same lock
        // (`is_live`), so the send delivers — no silent drop to a zombie.
        entry.complete(Some(decision));
    }

    /// Cascade a **session-wide answer** — a standing grant or a refusal — to
    /// every OTHER live pending record in the same session carrying the same
    /// `grant_key`.
    ///
    /// The stores behind this gate only affect FUTURE prompts; without this,
    /// identical calls that were already parked (concurrent subagents, a teams
    /// broadcast) would each still wait for their own click even though the
    /// user just answered that exact action. Cascading resolves them through
    /// the same [`Self::resolve_entry`] path a manual resolve takes.
    ///
    /// # Which decisions cascade
    ///
    /// * `AllowSession`, and `AllowAlways` **a fortiori** — a grant that
    ///   outlives the process certainly covers the identical call parked next
    ///   to the one that was answered. This condition was written as
    ///   `!= AllowSession` when the persistent tier could not exist; leaving it
    ///   that way would have made the widest possible answer the ONE that fails
    ///   to release its siblings (判据 §0, enumeration goes stale).
    /// * `Deny`, carrying the human's own words with it. This arm used to be
    ///   excluded on the grounds that "a deny is about THIS call, not the
    ///   action" — but the [`DenialLedger`] two files over answers the same
    ///   question the other way: a refusal is sticky **for the action** for the
    ///   rest of the session, and the very next identical call is auto-refused
    ///   without a card. So whether one "no" covered the identical call parked
    ///   beside it came down to a **race** — the ledger caught the sibling that
    ///   arrived a moment later and missed the one already waiting, which is
    ///   precisely the concurrent case this cascade exists for. The cost of the
    ///   old behaviour was not only clicks: each extra card the user dismissed
    ///   was another refusal on the brute-force breaker (see
    ///   `DenialLedger::record_denial`, which now counts intents, not cards).
    ///   opencode cascades a rejection across the whole session; this narrows
    ///   it to the identical action, which is the strongest form that cannot
    ///   refuse something the user never read.
    ///
    /// `AllowOnce` covers one invocation by definition and never cascades. A
    /// `None` key (no action identity: bare route escalations, cluster node
    /// approvals) never cascades.
    ///
    /// # Which cards the cascade may release
    ///
    /// `scope` is the answer's authority, not the card's shape:
    /// [`CascadeOriginScope::Any`] releases every identical card (an operator
    /// answers for the session), while
    /// [`CascadeOriginScope::Originator`] releases only the cards raised by
    /// the SAME originator as the addressed one. Two cards raised by different
    /// people in one group chat share a session key and an action identity, so
    /// without the originator scope the first member's click released the
    /// second member's parked call — a decision nobody asked for.
    ///
    /// [`DenialLedger`]: crate::sandbox::exec_approval::denial_ledger::DenialLedger
    fn cascade_to_identical_cards(
        pending: &mut HashMap<String, PendingEntry>,
        resolved_id: &str,
        session_key: &str,
        grant_key: Option<&str>,
        scope: &CascadeOriginScope,
        decision: ApprovalDecisionType,
        deny_reason: Option<String>,
    ) {
        let Some(key) = grant_key else {
            return;
        };
        if !matches!(
            decision,
            ApprovalDecisionType::AllowSession
                | ApprovalDecisionType::AllowAlways
                | ApprovalDecisionType::Deny
        ) {
            return;
        }
        let ids: Vec<String> = pending
            .iter()
            .filter(|(id, e)| {
                id.as_str() != resolved_id
                    && e.is_live()
                    && e.record.session_key == session_key
                    && e.record.grant_key.as_deref() == Some(key)
                    && (match scope {
                        CascadeOriginScope::Any => true,
                        CascadeOriginScope::Originator(expected) => {
                            e.record.originator_user_id.as_deref() == expected.as_deref()
                        }
                    })
            })
            .map(|(id, _)| id.clone())
            .collect();
        for cascade_id in ids {
            if let Some(entry) = pending.get_mut(&cascade_id) {
                // The reason rides along: a sibling refused by cascade must
                // reach the model with the same instruction the answered card
                // produced, or two identical calls get two different stories.
                //
                // `decision` was clamped to the ADDRESSED card's set. A sibling
                // may have been raised with a narrower ceiling (an
                // operator-tier card offering the persistent tier parked
                // beside an ordinary card at the session ceiling), so the
                // cascade re-clamps to the sibling's own set: the record must
                // not state a tier its card never offered. A denial is
                // unaffected — clamping only narrows.
                let decision = Self::clamp_decision(decision, &entry.record.allowed_decisions);
                Self::resolve_entry(entry, decision, deny_reason.clone());
                debug!(
                    id = %cascade_id,
                    cascaded_from = %resolved_id,
                    ?decision,
                    "Cascaded to an identical pending approval"
                );
            }
        }
    }

    /// Recognize both operator kinds before channel action parsing. This also
    /// recognizes dead entries; liveness is checked at resolution under lock.
    #[must_use]
    pub(crate) fn operator_approval_locale(&self, id: &str) -> Option<aleph_i18n::Locale> {
        self.pending
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .filter(|entry| entry.is_operator_only())
            .map(|entry| {
                entry
                    .record
                    .delivery_locale
                    .map_or_else(crate::gateway::i18n::delivery_locale, |locale| locale.0)
            })
    }

    /// Resolve an unresolved approval for `session_key` by position.
    ///
    /// A channel TEXT reply (`/approve` / `/deny`) carries no request id, so
    /// the inbound router resolves by session. With exactly one LIVE pending
    /// entry a bare reply is unambiguous and resolves it. With several —
    /// possible since approval-gated calls may share a parallel batch — a
    /// bare reply cannot say which card the user actually read, so nothing is
    /// resolved and [`SessionResolveOutcome::Ambiguous`] hands back the
    /// oldest-first list for an indexed retry (`/approve 2`).
    ///
    /// `index` is 1-based and addresses **the last listing SHOWN to this
    /// session** (snapshotted in `session_listings`), never the live list's
    /// current positions: between the listing and the reply, another card may
    /// resolve and a NEW one arrive, leaving the index in range but pointing
    /// at an entry the user never read. An index with no snapshot, past the
    /// snapshot's end, or addressing an entry that is no longer live,
    /// re-lists (and re-snapshots) instead of guessing.
    ///
    /// Liveness (`PendingEntry::is_live`) is what keeps the ordering honest:
    /// a cancelled run leaves an entry whose waiter is gone but whose `sender`
    /// is still `Some`, and being the oldest it would otherwise win this pick
    /// and swallow the approval meant for the card the user is actually
    /// looking at.
    pub fn resolve_for_session(
        &self,
        session_key: &str,
        index: Option<usize>,
        decision: ApprovalDecisionType,
        resolved_by: Option<String>,
        deny_reason: Option<String>,
    ) -> SessionResolveOutcome {
        self.resolve_for_session_with_locale(session_key, index, decision, resolved_by, deny_reason)
            .0
    }

    pub(crate) fn resolve_for_session_with_locale(
        &self,
        session_key: &str,
        index: Option<usize>,
        decision: ApprovalDecisionType,
        resolved_by: Option<String>,
        deny_reason: Option<String>,
    ) -> (SessionResolveOutcome, Option<Locale>) {
        let mut pending = self.pending.write().unwrap_or_else(|e| e.into_inner());

        // Intentional filter correction: exclude BOTH operator kinds BEFORE
        // building owner lists, positional snapshots, candidates or summaries.
        // Oldest-first owner entries keep the ordinary listing order.
        let mut live: Vec<(Instant, String)> = pending
            .iter()
            .filter(|(_, e)| {
                e.is_live() && !e.is_operator_only() && e.record.session_key == session_key
            })
            .map(|(id, e)| (e.created_at, id.clone()))
            .collect();
        live.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        // Render the listing AND snapshot it as the one thing a subsequent
        // indexed reply may address. Lock order: `pending` (held) → listings.
        let list_and_snapshot = |pending: &HashMap<String, PendingEntry>| {
            let ids: Vec<String> = live.iter().map(|(_, id)| id.clone()).collect();
            self.session_listings
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(session_key.to_string(), ids);
            live.iter()
                .enumerate()
                .map(|(i, (_, id))| {
                    let line = pending
                        .get(id)
                        .map(|e| Self::display_line(&e.record))
                        .unwrap_or_default();
                    (i + 1, line)
                })
                .collect()
        };

        let id = match (index, live.len()) {
            (_, 0) => {
                warn!(session_key = %session_key, "No pending approval for session");
                self.session_listings
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(session_key);
                return (SessionResolveOutcome::NothingPending, None);
            }
            (None, 1) => live[0].1.clone(),
            // Several cards, bare reply: refusing to guess IS the safety
            // property — FIFO here would approve a command the user may
            // never have read.
            (None, _) => {
                return (
                    SessionResolveOutcome::Ambiguous(list_and_snapshot(&pending)),
                    None,
                )
            }
            (Some(n), _) => {
                // Address the SNAPSHOT the user was shown, not live positions.
                let addressed = self
                    .session_listings
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(session_key)
                    .and_then(|ids| ids.get(n.wrapping_sub(1)).cloned());
                match addressed {
                    Some(id)
                        if pending.get(&id).is_some_and(|e| {
                            e.is_live()
                                && !e.is_operator_only()
                                && e.record.session_key == session_key
                        }) =>
                    {
                        id
                    }
                    // No listing was ever shown, the index is past its end, or
                    // the addressed card already resolved/expired — show a
                    // fresh listing rather than resolve something unread.
                    _ => {
                        return (
                            SessionResolveOutcome::Ambiguous(list_and_snapshot(&pending)),
                            None,
                        )
                    }
                }
            }
        };

        // Group-chat / paired-chat originator gate. When the card was raised
        // by a specific user (channel with a known sender), only THAT user may
        // resolve it — `/approve` / `/deny` from any other paired member is
        // silently ignored. The button-callback path goes through a separate
        // `authorize_actor` gate; this is the text-fallback twin so the
        // capability-without-originator fallback in `ChannelApprovalBridge`
        // doesn't widen to "any paired member". A `None` originator (e.g.
        // CLI / RPC with no chat context) preserves the legacy behaviour —
        // any `/approve` is honored.
        if let Some(entry) = pending.get(&id) {
            if let Some(ref expected) = entry.record.originator_user_id {
                match resolved_by.as_deref() {
                    Some(actual) if actual == expected.as_str() => {}
                    Some(_) | None => {
                        warn!(
                            id = %id,
                            expected = %expected,
                            actual = ?resolved_by,
                            "Rejecting /approve or /deny from non-originator \
                             (group-chat approval bypass guard)"
                        );
                        return (SessionResolveOutcome::NothingPending, None);
                    }
                }
            }
        }

        if let Some(entry) = pending.get_mut(&id) {
            if !entry.accepts_decision(decision) {
                return (SessionResolveOutcome::NothingPending, None);
            }
            let decision = Self::clamp_decision(decision, &entry.record.allowed_decisions);
            let locale = entry.record.delivery_locale;
            let summary = Self::display_line(&entry.record);
            Self::resolve_entry(entry, decision, deny_reason.clone());
            debug!(id = %id, ?decision, "Resolved approval by session");
            let (grant_key, originator) = pending
                .get(&id)
                .map(|e| {
                    (
                        e.record.grant_key.clone(),
                        e.record.originator_user_id.clone(),
                    )
                })
                .unwrap_or((None, None));
            Self::cascade_to_identical_cards(
                &mut pending,
                &id,
                session_key,
                grant_key.as_deref(),
                &CascadeOriginScope::Originator(originator),
                decision,
                deny_reason,
            );
            // A resolved session invalidates the positional snapshot it came
            // from: the positions shift with every resolve, so the snapshot is
            // stale the moment the card is answered, and the next ambiguous
            // reply re-lists (and re-snapshots) instead of guessing. Leaving
            // it behind would grow this map by one `Vec` per session that ever
            // hit an ambiguous listing — and unlike `pending`, nothing sweeps
            // it. Lock order: `pending` (held) → listings, as above.
            self.session_listings
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove(session_key);
            (
                SessionResolveOutcome::Resolved { decision, summary },
                locale,
            )
        } else {
            (SessionResolveOutcome::NothingPending, None)
        }
    }

    /// One-line, char-safe display form of a record for replies and the
    /// ambiguous listing — the command the user is being asked to approve.
    fn display_line(record: &ExecApprovalRecord) -> String {
        const MAX: usize = 120;
        let mut line: String = record.command.chars().take(MAX).collect();
        if record.command.chars().count() > MAX {
            line.push('…');
        }
        line
    }

    /// Clamp `requested` to a grant scope THIS card may honor.
    ///
    /// Delegates to [`ApprovalDecisionType::clamped_for`] — the single source
    /// of the narrowing rule — so the decision layer and the outcome layer
    /// ([`ApprovalDecisionType::to_outcome_within`]) can never disagree on the
    /// downgrade. `allowed` is the record's own
    /// [`ExecApprovalRecord::allowed_decisions`], derived once at the gate.
    fn clamp_decision(
        requested: ApprovalDecisionType,
        allowed: &[ApprovalDecisionType],
    ) -> ApprovalDecisionType {
        requested.clamped_for(allowed)
    }

    /// Get snapshot of a pending approval
    ///
    /// Consults `PendingEntry::is_live` so a consumer that asks "is this
    /// id still pending?" never sees a record whose sender is gone, whose
    /// deadline has passed, or whose `decision` is set. `list_pending` is
    /// the only path that may return a still-pending roster to a panel;
    /// `get_pending` was the second one and is now in lock-step.
    #[must_use]
    pub fn get_pending(&self, id: &str) -> Option<PendingApproval> {
        let pending = self.pending.read().unwrap_or_else(|e| e.into_inner());
        pending
            .get(id)
            .filter(|entry| entry.is_live())
            .map(|entry| PendingApproval {
                record: entry.record.clone(),
                remaining_ms: remaining_ms(entry, tokio::time::Instant::now()),
            })
    }

    /// List all LIVE pending approvals, oldest first.
    ///
    /// The backing map is unordered, so the order is imposed here: a client
    /// that must still fall back to positional rendering (an approval with no
    /// `tool_call_id`) at least gets a stable, meaningful sequence rather than
    /// hash order that reshuffles between calls.
    ///
    /// Entries whose waiter is gone (`PendingEntry::is_live`) are skipped: a
    /// Panel that reconnects must not render a card for a cancelled run, whose
    /// resolution can never reach anyone.
    #[must_use]
    pub fn list_pending(&self) -> Vec<PendingApproval> {
        let pending = self.pending.read().unwrap_or_else(|e| e.into_inner());
        let now = tokio::time::Instant::now();

        let mut out: Vec<PendingApproval> = pending
            .values()
            .filter(|entry| entry.is_live())
            .map(|entry| PendingApproval {
                record: entry.record.clone(),
                remaining_ms: remaining_ms(entry, now),
            })
            .collect();
        // `id` breaks the tie: two approvals raised in the same millisecond
        // must still come out in a fixed order across calls.
        out.sort_by(|a, b| {
            a.record
                .created_at_ms
                .cmp(&b.record.created_at_ms)
                .then_with(|| a.record.id.cmp(&b.record.id))
        });
        out
    }

    /// Retire a pending entry **without stamping a decision** and **without
    /// cascading** to identical siblings.
    ///
    /// Distinct from [`Self::resolve_with_reason`], which both stamps a
    /// decision on the record AND cascades session-level grants/denials to
    /// every other live pending entry in the same session carrying the same
    /// `grant_key`. Both behaviors are wrong for "nobody was ever asked": a
    /// `Deny` stamp records a refusal the user never made (the
    /// [`DenialLedger`](crate::sandbox::exec_approval::denial_ledger::DenialLedger)'s
    /// brute-force breaker counts it), and cascading that fake refusal would
    /// deny sibling cards parked beside this one — three transient delivery
    /// hiccups in a row would pause every gate in the conversation.
    ///
    /// `true` if a live entry was retired, `false` if no such entry existed
    /// (already resolved / expired / unknown id / sender already dropped).
    /// Any live waiter is woken with `None` — the same signal a sweep would
    /// give it — so the requester's `await_registered` returns
    /// `ResolvedDecision { decision: None, .. }` and the call is treated as
    /// a non-decision rather than a refusal.
    pub fn retire_pending(&self, id: &str) -> bool {
        let mut pending = self.pending.write().unwrap_or_else(|e| e.into_inner());
        if !pending.get(id).is_some_and(|e| e.is_live()) {
            return false;
        }
        // Liveness checked above; the `take()` extracts the sender so the
        // waiter (if any) wakes on a channel close and treats it as
        // "no decision" — semantically the same path a sweep would take,
        // with the cascade and the decision stamp suppressed.
        let mut entry = pending.remove(id).expect("just checked live");
        entry.complete(None);
        true
    }

    fn cleanup_expired_locked(
        pending: &mut HashMap<String, PendingEntry>,
        session_listings: &RwLock<HashMap<String, Vec<String>>>,
    ) {
        let now = tokio::time::Instant::now();

        pending.retain(|id, entry| {
            if entry.deadline.is_none() && entry.delivery_deadline.is_none() {
                return entry.sender.as_ref().is_some_and(|s| !s.is_closed());
            }
            // A timely response owns its reason until the waiter consumes
            // it or drops its registration, even if delivery ran long.
            let Some(sender) = entry.sender.as_ref() else {
                return true;
            };
            if entry.is_expired(now) || sender.is_closed() {
                // Send None to waiter
                entry.complete(None);
                debug!(id = %id, "Cleaned up expired approval");
                false
            } else {
                true
            }
        });

        // Lock order: pending (held) -> session_listings
        let mut listings = session_listings.write().unwrap_or_else(|e| e.into_inner());
        listings.retain(|session_key, _| {
            pending
                .values()
                .any(|e| e.record.session_key == *session_key)
        });
    }
}

impl Default for ExecApprovalManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::analysis::CommandAnalysis;
    use crate::exec::decision::ApprovalRequest;

    // Operator cards expire by their wire timestamp, independently of Tokio timers.
    fn expire_operator_card(manager: &ExecApprovalManager, id: &str) {
        let mut pending = manager.pending.write().unwrap();
        let entry = pending.get_mut(id).unwrap();
        assert!(entry.operator_once);
        entry.record.expires_at_ms = 1;
    }

    fn cleanup_expired(manager: &ExecApprovalManager) {
        let mut pending = manager.pending.write().unwrap_or_else(|e| e.into_inner());
        ExecApprovalManager::cleanup_expired_locked(&mut pending, &manager.session_listings);
    }

    #[tokio::test]
    async fn committed_decision_is_readable_before_the_resolver_wakes_the_receiver() {
        let manager = ExecApprovalManager::new();
        let (id, mut rx, _) = manager.register_delivery(manager.create(&mock_request(), 10_000));
        let (stamp, _) = rx.reply_timing().unwrap();
        // Freeze completion after the commit but before the channel wake-up.
        let denial = Some(ApprovalDecisionType::Deny);
        stamp.set((tokio::time::Instant::now(), denial)).unwrap();
        assert!(matches!(
            rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        let mut cx = Context::from_waker(std::task::Waker::noop());
        assert!(matches!(Pin::new(&mut rx).poll(&mut cx), Poll::Ready(Ok(d)) if d == denial));
        drop(rx);
        assert!(manager.get_pending(&id).is_none());
    }

    #[tokio::test]
    async fn failed_delivery_cannot_discard_an_answer_or_accept_a_late_one() {
        let manager = ExecApprovalManager::new();
        for early in [true, false] {
            let (id, rx, timeout) =
                manager.register_delivery(manager.create(&mock_request(), 10_000));
            let (generation, _) = rx.reply_timing().unwrap();
            if early {
                assert!(manager.resolve_with_reason(
                    &id,
                    ApprovalDecisionType::Deny,
                    None,
                    Some("declined".into())
                ));
            }
            assert_eq!(manager.finish_delivery(&id, &generation, false), early);
            assert!(!manager.resolve(&id, ApprovalDecisionType::AllowOnce, None));
            let response = manager.await_registered(id, rx, timeout).await;
            assert_eq!(
                response.decision,
                early.then_some(ApprovalDecisionType::Deny)
            );
            assert_eq!(response.deny_reason.as_deref(), early.then_some("declined"));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn approval_budget_only_delivered_requests_can_outlive_the_command_deadline() {
        let manager = ExecApprovalManager::new();
        for sent in [false, true] {
            let start = tokio::time::Instant::now();
            let elapsed = Duration::from_secs(1);
            let mut call = std::pin::pin!(budget::measure(start, start + elapsed, async {
                let (id, rx, timeout) =
                    manager.register_delivery(manager.create(&mock_request(), 10_000));
                let (generation, _) = rx.reply_timing().unwrap();
                if sent {
                    assert!(manager.finish_delivery(&id, &generation, true));
                    manager.await_human_reply(id, rx, timeout).await.decision
                } else {
                    budget::during_delivery(&generation, manager.await_registered(id, rx, timeout))
                        .await
                        .decision
                }
            }));
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(std::future::Future::poll(call.as_mut(), &mut cx).is_pending());
            let id = manager.list_pending()[0].record.id.clone();
            tokio::time::advance(elapsed).await;
            assert_eq!(manager.resolve(&id, ApprovalDecisionType::Deny, None), sent);
            if sent {
                assert_eq!(call.await.unwrap().0, Some(ApprovalDecisionType::Deny));
            } else {
                assert_eq!(call.await.unwrap_err(), budget::Failure::Timeout(elapsed));
            }
            assert!(manager.list_pending().is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn approval_budget_slow_delivery_cannot_extend_a_finite_card() {
        let manager = ExecApprovalManager::new();
        for delivery in [2, 6] {
            let (id, rx, timeout) =
                manager.register_pending(manager.create(&mock_request(), 5_000));
            let start = tokio::time::Instant::now();
            tokio::time::advance(Duration::from_secs(delivery)).await;
            let response = manager.await_human_reply(id.clone(), rx, timeout).await;
            assert!(response.decision.is_none());
            assert!(start.elapsed() <= Duration::from_millis(delivery.max(5) * 1000 + 2));
            assert!(!manager.resolve(&id, ApprovalDecisionType::AllowOnce, None));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn approval_budget_rejects_replies_at_or_after_deadline_before_first_poll() {
        let manager = ExecApprovalManager::new();
        for late_by in [Duration::ZERO, Duration::from_secs(1)] {
            let (id, rx, timeout) =
                manager.register_pending(manager.create(&mock_request(), 5_000));
            tokio::time::advance(timeout.unwrap() + late_by).await;
            assert!(!manager.resolve(&id, ApprovalDecisionType::AllowOnce, None));
            assert!(manager.get_pending(&id).is_none());
            assert!(manager.list_pending().is_empty());
            cleanup_expired(&manager);
            assert!(!manager.pending.read().unwrap().contains_key(&id));
            let response = manager.await_human_reply(id, rx, timeout).await;
            assert_eq!(response.decision, None);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn approval_budget_sweep_preserves_timely_reply_until_consumed() {
        let manager = ExecApprovalManager::new();
        let (id, rx, timeout) = manager.register_pending(manager.create(&mock_request(), 5_000));
        let remaining = Duration::from_millis(1);
        tokio::time::advance(timeout.unwrap() - remaining).await;
        assert_eq!(manager.get_pending(&id).unwrap().remaining_ms, 1);
        assert!(manager.resolve_with_reason(
            &id,
            ApprovalDecisionType::Deny,
            None,
            Some("declined before expiry".to_string())
        ));
        tokio::time::advance(Duration::from_secs(1)).await;
        cleanup_expired(&manager);
        assert!(manager.get_pending(&id).is_none());
        let response = manager.await_human_reply(id.clone(), rx, timeout).await;
        assert_eq!(response.decision, Some(ApprovalDecisionType::Deny));
        assert_eq!(
            response.deny_reason.as_deref(),
            Some("declined before expiry")
        );
        assert!(!manager.pending.read().unwrap().contains_key(&id));
    }

    #[tokio::test(start_paused = true)]
    async fn approval_budget_sweep_retires_consumed_finite_receiver() {
        let manager = ExecApprovalManager::new();
        let (id, rx, timeout) = manager.register_pending(manager.create(&mock_request(), 5_000));
        assert!(manager.resolve(&id, ApprovalDecisionType::AllowOnce, None));
        assert_eq!(rx.await.unwrap(), Some(ApprovalDecisionType::AllowOnce));
        tokio::time::advance(timeout.unwrap()).await;
        cleanup_expired(&manager);
        assert!(!manager.pending.read().unwrap().contains_key(&id));
    }

    #[tokio::test]
    async fn approval_budget_expired_while_waiting_for_registry_is_never_inserted() {
        let manager = ExecApprovalManager::new();
        let record = manager.create(&mock_request(), 0);
        let id = record.id.clone();
        let (ready, locked) = std::sync::mpsc::channel();
        let holder = manager.pending.clone();
        let owner = std::thread::spawn(move || {
            let _guard = holder.write().unwrap();
            ready.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(400));
        });
        locked.recv().unwrap();
        let start = tokio::time::Instant::now();
        let mut attempted = false;
        let result = budget::measure(start, start + Duration::from_millis(100), async {
            let (_, rx, _) = manager.register_pending(record);
            attempted = true;
            assert!(rx.generation.is_none());
            assert!(!manager.pending.read().unwrap().contains_key(&id));
            assert!(!manager.resolve(&id, ApprovalDecisionType::AllowOnce, None));
        })
        .await;
        owner.join().unwrap();
        assert!(attempted);
        assert!(matches!(result, Err(budget::Failure::Timeout(_))));
    }

    fn mock_request() -> ApprovalRequest {
        ApprovalRequest {
            id: uuid::Uuid::new_v4().to_string(),
            command: "npm install".to_string(),
            cwd: Some("/project".to_string()),
            analysis: CommandAnalysis::not_a_command(),
            agent_id: "main".to_string(),
            session_key: "agent:main:main".to_string(),
            reason: None,
            originator_user_id: None,
            grant_key: None,
            // The default ceiling every gate but the operator-tier confirm gate
            // raises its cards with.
            allowed_decisions: crate::exec::allowed_decisions::session_max(),
        }
    }

    /// A request raised by a card that DID offer the persistent tier — what
    /// `for_confirm_gate` produces for an operator-tier turn outside the
    /// declared floor.
    fn persistent_capable_request() -> ApprovalRequest {
        ApprovalRequest {
            allowed_decisions: crate::exec::allowed_decisions::with_persistent(),
            ..mock_request()
        }
    }

    /// A command the parser could not analyse must still raise a card: the
    /// gate already decided the command needs a human, so refusing to raise
    /// it here would deny the command on the parser's say-so. This used to
    /// be a `debug_assert!`, which panicked in every debug build.
    #[test]
    fn a_failed_analysis_still_raises_a_card() {
        let manager = ExecApprovalManager::new();
        let mut request = mock_request();
        request.analysis = CommandAnalysis::error("redirection is not allowed");

        let record = manager.create(&request, 60_000);

        assert_eq!(record.id, request.id);
        assert_eq!(record.command, request.command);
    }

    // Intentional filter correction: operator escalation cards never belong to
    // the originator's /approve list, even when the session/originator matches.
    #[tokio::test]
    async fn session_replies_hide_both_operator_kinds_before_listing_and_indexing() {
        for independent in [false, true] {
            let manager = ExecApprovalManager::new();
            let mut request = keyed_request("private", "s1", None);
            request.command = "PRIVATE target=+15550001111 body=private-canary".to_string();
            request.originator_user_id = Some("alice".to_string());
            let mut record = manager.create(&request, 60_000);
            record.operator_only = true;
            let (_id, mut rx, _timeout, guard) = if independent {
                let (id, rx, timeout, guard) = manager.register_operator_once(record).unwrap();
                // Prove the internal flag independently of the legacy flag.
                manager
                    .pending
                    .write()
                    .unwrap()
                    .get_mut(&id)
                    .unwrap()
                    .record
                    .operator_only = false;
                (id, rx, timeout, Some(guard))
            } else {
                let (id, rx, timeout) = manager.register_pending(record);
                (id, rx, timeout, None)
            };
            assert!(manager.operator_approval_locale("private").is_some());
            assert_eq!(
                manager
                    .resolve_for_channel("private", ApprovalDecisionType::AllowOnce, "alice",)
                    .0,
                ApprovalResolveOutcome::OperatorOnly,
            );
            for actor in [Some("alice".to_string()), None] {
                for index in [None, Some(1)] {
                    assert_eq!(
                        manager.resolve_for_session(
                            "s1",
                            index,
                            ApprovalDecisionType::AllowOnce,
                            actor.clone(),
                            None,
                        ),
                        SessionResolveOutcome::NothingPending,
                    );
                }
            }
            assert!(matches!(
                rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
            let (_a, rx_a, _) = manager
                .register_pending(manager.create(&keyed_request("owner-a", "s1", None), 60_000));
            let (_b, rx_b, _) = manager
                .register_pending(manager.create(&keyed_request("owner-b", "s1", None), 60_000));
            assert_eq!(
                manager.resolve_for_session(
                    "s1",
                    None,
                    ApprovalDecisionType::AllowOnce,
                    Some("alice".to_string()),
                    None,
                ),
                SessionResolveOutcome::Ambiguous(vec![
                    (1, "npm install".to_string()),
                    (2, "npm install".to_string()),
                ]),
            );
            assert_eq!(
                manager.session_listings.read().unwrap()["s1"],
                vec!["owner-a", "owner-b"]
            );
            // Simulate a listing shown before the filter correction: even a
            // stale indexed candidate must not address an operator-only card.
            manager
                .session_listings
                .write()
                .unwrap()
                .insert("s1".to_string(), vec!["private".to_string()]);
            assert!(matches!(
                manager.resolve_for_session("s1", Some(1), ApprovalDecisionType::AllowOnce, Some("alice".to_string()), None),
                SessionResolveOutcome::Ambiguous(cards) if cards.len() == 2 && cards.iter().all(|(_, line)| !line.contains("PRIVATE"))
            ));
            assert!(matches!(
                manager.resolve_for_session("s1", Some(1), ApprovalDecisionType::AllowOnce, Some("alice".to_string()), None),
                SessionResolveOutcome::Resolved { summary, .. } if summary == "npm install"
            ));
            assert_eq!(rx_a.await.unwrap(), Some(ApprovalDecisionType::AllowOnce));
            assert!(manager.get_pending("owner-b").is_some());
            assert!(manager.get_pending("private").is_some());
            // Trusted by-id resolution remains available to the operator RPC.
            assert!(manager.resolve(
                "private",
                ApprovalDecisionType::AllowOnce,
                Some("operator".to_string())
            ));
            assert_eq!(rx.await.unwrap(), Some(ApprovalDecisionType::AllowOnce));
            drop((rx_b, guard));
        }
    }

    // A guard must own its generation, not merely an id. Both sweep and explicit
    // retirement can free an id while its old guard/waiter still exists.
    #[tokio::test]
    async fn operator_once_stale_guard_and_wait_cleanup_preserve_reused_id() {
        for retirement in ["retire", "sweep"] {
            for (finish_wait, b_resolved) in [(false, false), (true, false), (true, true)] {
                let manager = ExecApprovalManager::new();
                let (id, rx_a, timeout_a, guard_a) = manager
                    .register_operator_once(
                        manager.create(&keyed_request("reused", "s1", None), 60_000),
                    )
                    .unwrap();
                if retirement == "retire" {
                    assert!(manager.retire_pending(&id));
                } else {
                    expire_operator_card(&manager, &id);
                    cleanup_expired(&manager);
                }
                assert!(!manager.pending.read().unwrap().contains_key(&id));
                let (id_b, rx_b, timeout_b, guard_b) = manager
                    .register_operator_once(
                        manager.create(&keyed_request("reused", "s1", None), 60_000),
                    )
                    .unwrap();
                // Exercise cleanup with a resolved B as well as a live B:
                // the old waiter must not harvest B's denial reason either.
                if b_resolved {
                    assert!(manager.resolve_with_reason(
                        &id_b,
                        ApprovalDecisionType::Deny,
                        None,
                        Some("B reason".to_string())
                    ));
                }
                if finish_wait {
                    assert_eq!(
                        guard_a.wait(rx_a, timeout_a).await,
                        ResolvedDecision::default()
                    );
                } else {
                    drop(rx_a);
                }
                drop(guard_a);
                assert!(
                    manager.pending.read().unwrap().contains_key(&id_b),
                    "{retirement}/{finish_wait}/{b_resolved} deleted B"
                );
                if !b_resolved {
                    assert!(manager.get_pending(&id_b).is_some());
                    assert!(manager.resolve_with_reason(
                        &id_b,
                        ApprovalDecisionType::Deny,
                        None,
                        Some("B reason".to_string())
                    ));
                }
                let resolved = guard_b.wait(rx_b, timeout_b).await;
                assert_eq!(resolved.decision, Some(ApprovalDecisionType::Deny));
                assert_eq!(resolved.deny_reason.as_deref(), Some("B reason"));
            }
        }
    }

    #[tokio::test]
    async fn duplicate_registration_refuses_without_overwriting_or_panicking() {
        for first_operator in [false, true] {
            let manager = ExecApprovalManager::new();
            let record =
                manager.create(&keyed_request("collision", "s1", None), NO_APPROVAL_TIMEOUT);
            let (id, rx, timeout, guard) = if first_operator {
                let (id, rx, timeout, guard) = manager.register_operator_once(record).unwrap();
                (id, rx, timeout, Some(guard))
            } else {
                let (id, rx, timeout) = manager.register_pending(record);
                (id, rx, timeout, None)
            };
            assert!(manager
                .register_operator_once(
                    manager.create(&keyed_request("collision", "s1", None), 60_000),
                )
                .is_none());
            let (refused_id, refused_rx, refused_timeout) = manager
                .register_pending(manager.create(&keyed_request("collision", "s1", None), 60_000));
            assert_eq!(
                manager
                    .await_registered(refused_id, refused_rx, refused_timeout)
                    .await,
                ResolvedDecision::default()
            );
            assert!(manager.get_pending(&id).is_some());
            assert!(manager.resolve(&id, ApprovalDecisionType::AllowOnce, None));
            let resolved = if let Some(ref guard) = guard {
                guard.wait(rx, timeout).await
            } else {
                manager.await_registered(id, rx, timeout).await
            };
            assert_eq!(resolved.decision, Some(ApprovalDecisionType::AllowOnce));
        }
    }

    #[tokio::test]
    async fn refused_ordinary_receiver_cannot_remove_resolved_original_or_steal_reason() {
        let manager = ExecApprovalManager::new();
        let record = manager.create(&keyed_request("duplicate", "s1", None), NO_APPROVAL_TIMEOUT);
        let (id, rx_a, timeout_a) = manager.register_pending(record.clone());
        let (duplicate_id, rx_d, timeout_d) = manager.register_pending(record);
        // Resolve BEFORE the refused receiver waits: sender=None is not ownership.
        assert!(manager.resolve_with_reason(
            &id,
            ApprovalDecisionType::Deny,
            None,
            Some("A exact reason".to_string())
        ));
        assert!(
            rx_d.generation.is_none(),
            "a refused duplicate owns no entry"
        );
        assert_eq!(
            manager
                .await_registered(duplicate_id, rx_d, timeout_d)
                .await,
            ResolvedDecision::default()
        );
        assert!(manager.pending.read().unwrap().contains_key(&id));
        assert_eq!(
            manager.await_registered(id, rx_a, timeout_a).await,
            ResolvedDecision {
                decision: Some(ApprovalDecisionType::Deny),
                deny_reason: Some("A exact reason".to_string()),
            }
        );
    }

    #[tokio::test]
    async fn retired_ordinary_receiver_cleanup_preserves_reused_resolved_entry_reason() {
        for resolve_a in [false, true] {
            let manager = ExecApprovalManager::new();
            let record = manager.create(
                &keyed_request("reused-ordinary", "s1", None),
                NO_APPROVAL_TIMEOUT,
            );
            let (id, rx_a, timeout_a) = manager.register_pending(record.clone());
            if resolve_a {
                assert!(manager.resolve_with_reason(
                    &id,
                    ApprovalDecisionType::Deny,
                    None,
                    Some("A exact reason".to_string())
                ));
                // retire_pending deliberately retires live cards only. A
                // resolved no-expiry tombstone is removed by the real sweep.
                cleanup_expired(&manager);
                assert!(!manager.pending.read().unwrap().contains_key(&id));
            } else {
                assert!(manager.retire_pending(&id));
            }
            let (id_b, rx_b, timeout_b) = manager.register_pending(record);
            assert!(manager.resolve_with_reason(
                &id_b,
                ApprovalDecisionType::Deny,
                None,
                Some("B exact reason".to_string())
            ));
            let resolved_a = manager.await_registered(id, rx_a, timeout_a).await;
            assert_eq!(
                resolved_a.decision,
                resolve_a.then_some(ApprovalDecisionType::Deny)
            );
            // A's record was retired; its receiver cannot harvest B's reason.
            assert_eq!(resolved_a.deny_reason, None);
            assert!(manager.pending.read().unwrap().contains_key(&id_b));
            assert_eq!(
                manager.await_registered(id_b, rx_b, timeout_b).await,
                ResolvedDecision {
                    decision: Some(ApprovalDecisionType::Deny),
                    deny_reason: Some("B exact reason".to_string()),
                }
            );
        }
    }

    #[tokio::test]
    async fn operator_guard_refuses_a_different_registration_receiver() {
        let manager = ExecApprovalManager::new();
        let (id_a, rx_a, timeout_a, guard_a) = manager
            .register_operator_once(
                manager.create(&keyed_request("guard-a", "s1", None), NO_APPROVAL_TIMEOUT),
            )
            .unwrap();
        let (id_b, rx_b, timeout_b, guard_b) = manager
            .register_operator_once(
                manager.create(&keyed_request("guard-b", "s1", None), NO_APPROVAL_TIMEOUT),
            )
            .unwrap();
        assert!(manager.resolve_with_reason(
            &id_b,
            ApprovalDecisionType::Deny,
            None,
            Some("B exact reason".to_string())
        ));
        assert_eq!(
            guard_a.wait(rx_b, timeout_b).await,
            ResolvedDecision::default()
        );
        assert!(manager.pending.read().unwrap().contains_key(&id_b));
        assert!(manager.get_pending(&id_a).is_some());
        assert!(manager.resolve_with_reason(
            &id_a,
            ApprovalDecisionType::Deny,
            None,
            Some("A exact reason".to_string())
        ));
        assert_eq!(
            guard_a.wait(rx_a, timeout_a).await.deny_reason.as_deref(),
            Some("A exact reason")
        );
        drop(guard_b);
    }

    // The installed audit receiver captures the real resolve -> discord hook ->
    // SecurityAuditLog::log chain, not a mocked snapshot or a bounded preview.
    #[tokio::test]
    #[serial_test::serial(global_audit_log)]
    async fn operator_once_audit_never_emits_private_target_body_or_prefix_on_allow_or_deny() {
        use crate::approval::callback_sink::ManagerCallbackSink;
        use crate::gateway::inbound_router::approval_callback::ApprovalCallbackSink;
        use crate::security::audit::{self, SecurityAuditLog};
        let _serial = audit::AUDIT_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        struct ResetAudit;
        impl Drop for ResetAudit {
            fn drop(&mut self) {
                audit::clear_global_for_test();
            }
        }
        let (log, mut audit_rx) = SecurityAuditLog::new(audit::TEST_LOG_CAPACITY);
        audit::replace_global_for_test(&log);
        let _reset = ResetAudit;
        for (decision, label) in [
            (ApprovalDecisionType::AllowOnce, "allow_once"),
            (ApprovalDecisionType::Deny, "deny"),
        ] {
            let manager = Arc::new(ExecApprovalManager::new());
            let mut request = keyed_request(&format!("once-audit-{label}"), "s1", None);
            request.command = format!(
                "PRIVATE-CANARY target=+15559998888 body=secret-canary{}",
                "x".repeat(5000)
            );
            request.originator_user_id = Some("once-audit-actor".to_string());
            let (id, rx, timeout, guard) = manager
                .register_operator_once(ExecApprovalRecord::from_request(&request, 60_000))
                .unwrap();
            let sink = ManagerCallbackSink::new(manager.clone());
            let callback = sink
                .handle_callback(&format!("approve:{id}:once"), "once-audit-actor")
                .await
                .unwrap();
            assert!(!callback.resolved);
            tokio::task::yield_now().await;
            while let Ok(row) = audit_rx.try_recv() {
                assert_ne!(
                    row.actor_user.as_deref(),
                    Some("once-audit-actor"),
                    "a blocked callback emitted an audit row"
                );
            }
            assert!(manager.resolve(&id, decision, Some("once-audit-actor".to_string())));
            assert_eq!(guard.wait(rx, timeout).await.decision, Some(decision));
            let row = tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let row = audit_rx.recv().await.expect("audit receiver closed");
                    if row.actor_user.as_deref() == Some("once-audit-actor") {
                        break row;
                    }
                }
            })
            .await
            .expect("resolution must reach the installed audit hook");
            assert_eq!(row.detail, format!("discord.command.approval.resolved: {label} action operator once approval id={id}"));
            for canary in [
                "PRIVATE-CANARY",
                "+15559998888",
                "secret-canary",
                "target=",
                "body=",
            ] {
                assert!(
                    !format!("{row:?}").contains(canary),
                    "audit leaked {canary}"
                );
            }
        }
        // Existing config-tier audit policy is deliberately NOT broadened.
        let manager = ExecApprovalManager::new();
        let mut record = manager.create(&keyed_request("config-audit", "s1", None), 60_000);
        record.command = "ordinary-config-command".to_string();
        record.operator_only = true;
        let (id, rx, timeout) = manager.register_pending(record);
        assert!(manager.resolve(
            &id,
            ApprovalDecisionType::AllowOnce,
            Some("config-audit-actor".to_string())
        ));
        manager.await_registered(id, rx, timeout).await;
        let row = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let row = audit_rx.recv().await.unwrap();
                if row.actor_user.as_deref() == Some("config-audit-actor") {
                    break row;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(
            row.detail,
            "discord.command.approval.resolved: allow_once ordinary-config-command"
        );
    }

    // Unlike get_pending/list_pending (which hide dead entries), inspect the
    // backing map here to prove RAII physically unregisters every state.
    #[tokio::test]
    async fn operator_once_guard_unregisters_live_resolved_expired_and_abandoned_entries() {
        for state in ["live", "resolved", "expired", "abandoned", "waiting"] {
            let manager = ExecApprovalManager::new();
            let record = manager.create(&mock_request(), 60_000);
            let (id, rx, timeout, guard) = manager.register_operator_once(record).unwrap();
            let mut rx = Some(rx);
            match state {
                "resolved" => {
                    assert!(manager.resolve(&id, ApprovalDecisionType::AllowOnce, None));
                }
                "expired" => {
                    expire_operator_card(&manager, &id);
                    assert!(manager.get_pending(&id).is_none());
                }
                _ => {}
            }
            if state == "waiting" {
                let mut wait = Box::pin(guard.wait(rx.take().unwrap(), timeout));
                assert!(std::future::Future::poll(
                    wait.as_mut(),
                    &mut std::task::Context::from_waker(std::task::Waker::noop())
                )
                .is_pending());
                drop(wait);
            } else if state == "abandoned" {
                drop(rx.take());
            }
            assert!(manager.pending.read().unwrap().contains_key(&id));
            drop(guard);
            assert!(
                !manager.pending.read().unwrap().contains_key(&id),
                "{state} must be physically removed even without a sweep"
            );
            if let Some(rx) = rx {
                if state == "resolved" {
                    assert_eq!(rx.await.unwrap(), Some(ApprovalDecisionType::AllowOnce));
                } else {
                    assert!(rx.await.is_err(), "unregister closes without stamping Deny");
                }
            }
        }
    }

    // Verify the real requester owns the guard, not merely that a standalone
    // guard works: dropped receivers are hidden by list_pending/get_pending.
    #[tokio::test(start_paused = true)]
    async fn operator_once_requester_physically_removes_entries_on_every_nondecision_exit() {
        use crate::approval::OperatorApprovalRequester;
        use crate::gateway::event_bus::GatewayEventBus;
        use crate::sandbox::exec_approval::{gate::ApprovalOutcome, ApprovalAction};
        use tokio_util::sync::CancellationToken;
        for exit in ["drop", "cancel", "deadline", "bus-zero"] {
            let manager = Arc::new(ExecApprovalManager::new());
            let bus = Arc::new(GatewayEventBus::new());
            let subscriber = if exit == "bus-zero" {
                None
            } else {
                Some(bus.subscribe_typed())
            };
            let requester = OperatorApprovalRequester::for_config_tier(manager.clone(), bus);
            let action = ApprovalAction::bare("telephone", "single use");
            let cancel = CancellationToken::new();
            let mut future = Box::pin(requester.request_operator_once(
                &action,
                &cancel,
                tokio::time::Instant::now() + Duration::from_secs(10),
            ));
            let poll = |f: std::pin::Pin<&mut _>| {
                std::future::Future::poll(
                    f,
                    &mut std::task::Context::from_waker(std::task::Waker::noop()),
                )
            };
            if exit == "bus-zero" {
                let std::task::Poll::Ready(response) = poll(future.as_mut()) else {
                    panic!("delivery failure must not wait");
                };
                assert_eq!(response.outcome, ApprovalOutcome::Denied);
            } else {
                assert!(poll(future.as_mut()).is_pending());
                assert_eq!(manager.pending.read().unwrap().len(), 1);
                match exit {
                    "drop" => drop(future),
                    _ => {
                        if exit == "cancel" {
                            cancel.cancel();
                        } else {
                            tokio::time::advance(Duration::from_secs(10)).await;
                        }
                        let std::task::Poll::Ready(response) = poll(future.as_mut()) else {
                            panic!("exit ignored");
                        };
                        assert_eq!(response.outcome, ApprovalOutcome::Denied);
                    }
                }
            }
            assert!(
                manager.pending.read().unwrap().is_empty(),
                "{exit} must not leave even a hidden zombie"
            );
            drop(subscriber);
        }
    }

    #[tokio::test]
    async fn operator_once_registration_isolated_from_grant_and_denial_cascades() {
        let manager = ExecApprovalManager::new();
        let record = manager.create(&keyed_request("isolated", "s1", Some("k1")), 60_000);
        let (id, rx, timeout, guard) = manager.register_operator_once(record).unwrap();
        let record = manager.get_pending(&id).unwrap().record;
        assert!(record.operator_only);
        assert!(record.grant_key.is_none());
        assert_eq!(record.session_key, "s1");
        assert_eq!(
            record.allowed_decisions,
            vec![ApprovalDecisionType::AllowOnce, ApprovalDecisionType::Deny]
        );
        let (sibling, mut sibling_rx, _) = manager
            .register_pending(manager.create(&keyed_request("sibling", "s1", Some("k1")), 60_000));
        let (source, source_rx, source_timeout) = manager
            .register_pending(manager.create(&keyed_request("source", "s1", Some("k1")), 60_000));
        // An ordinary standing grant must not reach this isolated waiter.
        assert!(manager.resolve(&source, ApprovalDecisionType::AllowSession, None));
        assert_eq!(
            sibling_rx.try_recv().unwrap(),
            Some(ApprovalDecisionType::AllowSession)
        );
        assert!(manager.get_pending(&id).is_some());
        manager
            .await_registered(source, source_rx, source_timeout)
            .await;
        // Register another identical sibling, then deny the isolated card.
        let (sibling2, mut sibling2_rx, _) = manager
            .register_pending(manager.create(&keyed_request("sibling2", "s1", Some("k1")), 60_000));
        assert!(manager.resolve(&id, ApprovalDecisionType::Deny, None));
        assert_eq!(
            guard.wait(rx, timeout).await.decision,
            Some(ApprovalDecisionType::Deny)
        );
        assert!(manager.get_pending(&sibling2).is_some());
        assert!(matches!(
            sibling2_rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        drop(guard);
        assert!(manager.pending.read().unwrap().contains_key(&sibling));
    }

    #[tokio::test]
    async fn operator_once_rejects_wider_decisions_but_ordinary_once_cards_still_clamp() {
        let manager = ExecApprovalManager::new();
        let (id, rx, timeout, guard) = manager
            .register_operator_once(manager.create(&mock_request(), 60_000))
            .unwrap();
        for decision in [
            ApprovalDecisionType::AllowSession,
            ApprovalDecisionType::AllowAlways,
        ] {
            assert!(!manager.resolve(&id, decision, None));
            assert!(manager.get_pending(&id).is_some());
            assert_eq!(
                manager.resolve_for_session("agent:main:main", None, decision, None, None),
                SessionResolveOutcome::NothingPending
            );
            assert!(manager.get_pending(&id).is_some());
        }
        assert!(manager.resolve(&id, ApprovalDecisionType::AllowOnce, None));
        assert_eq!(
            guard.wait(rx, timeout).await.decision,
            Some(ApprovalDecisionType::AllowOnce)
        );
        drop(guard);
        let mut request = mock_request();
        request.allowed_decisions = crate::exec::allowed_decisions::once_only();
        let (id, rx, timeout) =
            manager.register_pending(manager.create(&request, NO_APPROVAL_TIMEOUT));
        assert!(timeout.is_none());
        assert!(manager.resolve(&id, ApprovalDecisionType::AllowAlways, None));
        assert_eq!(
            manager.await_registered(id, rx, timeout).await.decision,
            Some(ApprovalDecisionType::AllowOnce),
            "ordinary cards retain scope narrowing"
        );
    }

    #[test]
    fn test_create_record() {
        let manager = ExecApprovalManager::new();
        let request = mock_request();

        let record = manager.create(&request, 60_000);

        assert_eq!(record.id, request.id);
        assert_eq!(record.command, "npm install");
        assert!(record.expires_at_ms > record.created_at_ms);
    }

    /// The no-timeout ruling (2026-08-28): `NO_APPROVAL_TIMEOUT` is a sentinel,
    /// not a duration — `now + 0` would stamp "expires immediately" and the
    /// first sweep would retire the card as a silent timeout. The record must
    /// carry the no-expiry `expires_at_ms == 0` and never report expired.
    #[test]
    fn no_approval_timeout_maps_to_no_expiry_sentinel() {
        let manager = ExecApprovalManager::new();
        let record = manager.create(&mock_request(), NO_APPROVAL_TIMEOUT);
        assert_eq!(record.expires_at_ms, 0);
        assert!(!record.is_expired());
    }

    /// End-to-end: a no-expiry card is not time-swept, waits indefinitely, and
    /// resolves when the operator answers — and the sweep still retires it once
    /// the waiter is gone (aborted run), so it cannot linger forever.
    #[tokio::test]
    async fn no_expiry_card_waits_until_resolved_and_is_not_swept() {
        let manager = ExecApprovalManager::new();
        let record = manager.create(&mock_request(), NO_APPROVAL_TIMEOUT);
        let (id, rx, timeout) = manager.register_pending(record);
        assert!(
            timeout.is_none(),
            "no-expiry card must not carry a deadline"
        );

        // Two sweeps must not retire a live no-expiry card.
        cleanup_expired(&manager);
        cleanup_expired(&manager);
        assert!(manager.get_pending(&id).is_some());

        manager.resolve(&id, ApprovalDecisionType::AllowOnce, None);
        let resolved = manager.await_registered(id.clone(), rx, timeout).await;
        assert_eq!(resolved.decision, Some(ApprovalDecisionType::AllowOnce));
    }

    /// Defect D: with two tool calls in flight the client cannot pair approvals
    /// to tool rows by position — the pending map is unordered. Each record must
    /// carry the id of the tool call it actually gates, and `list_pending` must
    /// come out in a stable, oldest-first order.
    #[tokio::test]
    async fn concurrent_approvals_carry_distinct_tool_call_ids() {
        use crate::approval::{with_call_identity, CallIdentity};

        fn identity(call_id: &str) -> Option<CallIdentity> {
            Some(CallIdentity {
                turn_id: crate::session::events::TurnId::nil(),
                call_id: call_id.to_string(),
            })
        }

        let manager = ExecApprovalManager::new();
        let mut first = mock_request();
        first.id = "ap-a".to_string();
        let mut second = mock_request();
        second.id = "ap-b".to_string();

        let rec_a = with_call_identity(identity("toolu_a"), async {
            manager.create(&first, 60_000)
        })
        .await;
        let rec_b = with_call_identity(identity("toolu_b"), async {
            manager.create(&second, 60_000)
        })
        .await;
        let (_ia, _rx_a, _ta) = manager.register_pending(rec_a);
        let (_ib, _rx_b, _tb) = manager.register_pending(rec_b);

        let pending = manager.list_pending();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].record.id, "ap-a", "oldest first, stable order");
        assert_eq!(pending[0].record.tool_call_id.as_deref(), Some("toolu_a"));
        assert_eq!(pending[1].record.id, "ap-b");
        assert_eq!(pending[1].record.tool_call_id.as_deref(), Some("toolu_b"));
    }

    /// An approval raised outside tool dispatch (cluster node, raw exec command)
    /// has no owning tool row and must say so rather than borrow a stale id.
    #[test]
    fn approval_outside_tool_dispatch_has_no_tool_call_id() {
        let manager = ExecApprovalManager::new();
        let record = manager.create(&mock_request(), 60_000);
        assert!(record.tool_call_id.is_none());
    }

    #[tokio::test]
    async fn resolve_after_register_before_await_is_not_lost() {
        // Regression: register_pending must make the entry resolvable BEFORE the
        // caller awaits, so a resolver racing right after a published
        // notification is not lost (resolve-before-register → spurious timeout).
        let manager = ExecApprovalManager::new();
        let record = manager.create(&mock_request(), 60_000);

        let (id, rx, timeout) = manager.register_pending(record);
        // Resolve immediately — entry must already exist in `pending`.
        assert!(
            manager.resolve(&id, ApprovalDecisionType::AllowOnce, None),
            "resolve must find the entry registered by register_pending"
        );
        let resolved = manager.await_registered(id, rx, timeout).await;
        assert_eq!(resolved.decision, Some(ApprovalDecisionType::AllowOnce));
    }

    #[tokio::test]
    async fn resolve_by_id_reports_false_for_an_abandoned_waiter() {
        // Twin parity with the clarification manager: a run cancelled while its
        // approval was parked drops the receiver. A late button tap / RPC that
        // resolves this zombie by id must report `false` — the callback sink
        // and `exec.approval.resolve` speak "✅ Allowed" only on a `true`, and
        // the decision would reach nobody. Before the fix `resolve` checked only
        // `sender.is_none()` and returned `true` for the dead entry.
        let manager = ExecApprovalManager::new();
        let record = manager.create(&mock_request(), 60_000);
        let (id, rx, _timeout) = manager.register_pending(record);
        drop(rx); // the awaiting `ask_user`/tool future is gone (aborted run)

        assert!(
            !manager.resolve(&id, ApprovalDecisionType::AllowOnce, None),
            "resolving an abandoned (receiver-closed) approval must report false"
        );
    }

    #[tokio::test]
    async fn resolve_by_id_reports_false_for_an_expired_entry() {
        // An expired card is not a decision surface: resolving it by id must be
        // a no-op false, matching `resolve_for_session`'s liveness filter and
        // the clarification twin's `resolve_after_expiry`.
        let manager = ExecApprovalManager::new();
        let record = manager.create(&mock_request(), 1); // 1ms window
        let (id, _rx, _timeout) = manager.register_pending(record);
        tokio::time::sleep(Duration::from_millis(10)).await;

        assert!(
            !manager.resolve(&id, ApprovalDecisionType::AllowOnce, None),
            "resolving an expired approval by id must report false"
        );
    }

    /// A resolve stamps the decision, wakes the waiter, and takes the record
    /// out of the pending set.
    ///
    /// That last part is the contract `get_pending` states — it filters on
    /// `is_live()`, and an entry whose waiter has been woken is not live. This
    /// asserted `is_some()` from back when a resolved record stayed readable
    /// by id, and had been failing ever since the liveness filter (the thing
    /// that stops a resolved-or-abandoned approval from being resolved twice)
    /// landed. The decision is now read where it actually has to arrive: at
    /// the waiter.
    ///
    /// It also goes through `register_pending` rather than reaching into the
    /// map, so what is under test is the real registration path.
    #[tokio::test]
    async fn test_resolve_approval() {
        let manager = ExecApprovalManager::new();
        let record = manager.create(&mock_request(), 60_000);
        let (id, rx, _timeout) = manager.register_pending(record);

        assert!(manager.resolve(&id, ApprovalDecisionType::AllowOnce, None));
        assert_eq!(
            rx.await.expect("the waiter must be woken, not dropped"),
            Some(ApprovalDecisionType::AllowOnce)
        );
        assert!(
            manager.get_pending(&id).is_none(),
            "a resolved approval is no longer pending"
        );
        assert!(
            !manager.resolve(&id, ApprovalDecisionType::Deny, None),
            "a second resolve must report false rather than overwrite the decision"
        );
    }

    #[test]
    fn test_list_pending() {
        let manager = ExecApprovalManager::new();

        // Register through the real path and KEEP the receivers alive: an entry
        // whose waiter is gone is a zombie and deliberately not listed.
        let record1 = manager.create(&mock_request(), 60_000);
        let (_id1, _rx1, _t1) = manager.register_pending(record1);
        let record2 = manager.create(&mock_request(), 60_000);
        let (_id2, _rx2, _t2) = manager.register_pending(record2);

        let pending = manager.list_pending();
        assert_eq!(pending.len(), 2);
    }

    #[tokio::test]
    async fn abandoned_waiter_cannot_steal_a_live_cards_session_approval() {
        let manager = ExecApprovalManager::new();

        // Run A raises a card, then is cancelled: its waiter future is dropped
        // while the entry is still well inside its 60s deadline.
        let mut cancelled = mock_request();
        cancelled.id = "zombie".to_string();
        let rec = manager.create(&cancelled, 60_000);
        let session_key = rec.session_key.clone();
        let (_zid, rx, _t) = manager.register_pending(rec);
        drop(rx); // cancelled run — receiver gone, sender still Some

        // Run B raises a real card on the same session.
        let mut live = mock_request();
        live.id = "live".to_string();
        let rec2 = manager.create(&live, 60_000);
        let (live_id, rx2, timeout) = manager.register_pending(rec2);

        // The user types `/approve` on the channel. One LIVE card — the
        // zombie must not make this ambiguous.
        assert!(matches!(
            manager.resolve_for_session(
                &session_key,
                None,
                ApprovalDecisionType::AllowOnce,
                None,
                None,
            ),
            SessionResolveOutcome::Resolved {
                decision: ApprovalDecisionType::AllowOnce,
                ..
            }
        ));

        // It must reach the LIVE card, not the older zombie.
        assert_eq!(
            manager
                .await_registered(live_id, rx2, timeout)
                .await
                .decision,
            Some(ApprovalDecisionType::AllowOnce),
            "the live card must receive the approval; an abandoned waiter must not \
             win the session FIFO"
        );
        // And the zombie must not be renderable as a card.
        assert!(manager
            .list_pending()
            .iter()
            .all(|p| p.record.id != "zombie"));
    }

    /// `/deny <reason>` end-to-end at the manager layer: the reason stamped by
    /// the resolver must come back out of `await_registered` with the decision,
    /// and must NOT survive onto an approval.
    #[tokio::test]
    async fn deny_reason_rides_the_resolved_decision() {
        let manager = ExecApprovalManager::new();
        let record = manager.create(&mock_request(), 60_000);
        let session_key = record.session_key.clone();
        let (id, rx, timeout) = manager.register_pending(record);
        assert!(matches!(
            manager.resolve_for_session(
                &session_key,
                None,
                ApprovalDecisionType::Deny,
                None,
                Some("wrong directory, use /tmp".to_string()),
            ),
            SessionResolveOutcome::Resolved {
                decision: ApprovalDecisionType::Deny,
                ..
            }
        ));
        let resolved = manager.await_registered(id, rx, timeout).await;
        assert_eq!(resolved.decision, Some(ApprovalDecisionType::Deny));
        assert_eq!(
            resolved.deny_reason.as_deref(),
            Some("wrong directory, use /tmp")
        );

        // A reason on an APPROVAL is dropped — it means nothing there.
        let record = manager.create(&mock_request(), 60_000);
        let (id, rx, timeout) = manager.register_pending(record);
        assert!(manager.resolve_with_reason(
            &id,
            ApprovalDecisionType::AllowOnce,
            None,
            Some("noise".to_string()),
        ));
        let resolved = manager.await_registered(id, rx, timeout).await;
        assert_eq!(resolved.decision, Some(ApprovalDecisionType::AllowOnce));
        assert_eq!(resolved.deny_reason, None);
    }

    #[test]
    fn clamp_downgrades_allow_always_to_session() {
        // A card raised at the session ceiling can never produce more than a
        // session grant, whoever posts the decision.
        let ceiling = crate::exec::allowed_decisions::session_max();
        assert_eq!(
            ExecApprovalManager::clamp_decision(ApprovalDecisionType::AllowAlways, &ceiling),
            ApprovalDecisionType::AllowSession
        );
        // Other decisions pass through untouched; approvals are never escalated
        // or turned into denials here.
        for decision in [
            ApprovalDecisionType::AllowOnce,
            ApprovalDecisionType::AllowSession,
            ApprovalDecisionType::Deny,
        ] {
            assert_eq!(
                ExecApprovalManager::clamp_decision(decision, &ceiling),
                decision
            );
        }
    }

    /// The other half of the same rule: when the card DID offer the persistent
    /// tier, the human's answer survives to the waiter unchanged. Without this
    /// the feature is unreachable; without the test above it is unbounded.
    #[tokio::test]
    async fn a_card_that_offered_the_persistent_tier_keeps_it() {
        let manager = ExecApprovalManager::new();
        let record = manager.create(&persistent_capable_request(), 60_000);
        let (id, rx, timeout) = manager.register_pending(record);
        assert!(manager.resolve(&id, ApprovalDecisionType::AllowAlways, None));
        let resolved = manager.await_registered(id, rx, timeout).await;
        assert_eq!(resolved.decision, Some(ApprovalDecisionType::AllowAlways));
    }

    /// The wire is the attack surface, not the button: a client that posts
    /// `allow-always` at a card raised WITHOUT the tier is narrowed, not obeyed.
    /// This is the whole reason `allowed_decisions` is enforced server-side.
    #[tokio::test]
    async fn an_unoffered_allow_always_is_narrowed_on_the_wire() {
        let manager = ExecApprovalManager::new();
        let record = manager.create(&mock_request(), 60_000);
        let (id, rx, timeout) = manager.register_pending(record);
        assert!(manager.resolve(&id, ApprovalDecisionType::AllowAlways, None));
        let resolved = manager.await_registered(id, rx, timeout).await;
        assert_eq!(
            resolved.decision,
            Some(ApprovalDecisionType::AllowSession),
            "a decision the card never offered must not reach the waiter"
        );
    }

    #[test]
    fn resolve_reports_session_grant_for_allow_always() {
        // The effective decision a resolver sees must never claim permanence.
        let manager = ExecApprovalManager::new();
        let record = manager.create(&mock_request(), 60_000);
        let session_key = record.session_key.clone();
        let (_id, _rx, _timeout) = manager.register_pending(record);

        assert!(matches!(
            manager.resolve_for_session(
                &session_key,
                None,
                ApprovalDecisionType::AllowAlways,
                None,
                None,
            ),
            SessionResolveOutcome::Resolved {
                decision: ApprovalDecisionType::AllowSession,
                ..
            }
        ));
    }

    /// The widest answer must not be the one that fails to release its
    /// siblings. The cascade condition was `== AllowSession`, written when the
    /// persistent tier could not exist; a user answering "always" on one of two
    /// identical parked cards would have left the other waiting for a click.
    #[tokio::test]
    async fn a_persistent_grant_cascades_to_identical_pending_cards() {
        let manager = ExecApprovalManager::new();
        let mut first = persistent_capable_request();
        first.id = "card-1".to_string();
        first.grant_key = Some("fp-shared".to_string());
        let rec1 = manager.create(&first, 60_000);
        let (id1, rx1, t1) = manager.register_pending(rec1);

        let mut second = persistent_capable_request();
        second.id = "card-2".to_string();
        second.grant_key = Some("fp-shared".to_string());
        let rec2 = manager.create(&second, 60_000);
        let (id2, rx2, t2) = manager.register_pending(rec2);

        // The human answers ONE card with the persistent tier.
        assert!(manager.resolve(&id1, ApprovalDecisionType::AllowAlways, None));

        assert_eq!(
            manager.await_registered(id1, rx1, t1).await.decision,
            Some(ApprovalDecisionType::AllowAlways)
        );
        assert_eq!(
            manager.await_registered(id2, rx2, t2).await.decision,
            Some(ApprovalDecisionType::AllowAlways),
            "the identical card parked beside it must not still be waiting"
        );
    }

    /// A member's answer must not release a card ANOTHER member raised.
    ///
    /// Two cards raised by different people in one group chat share a
    /// session key and an action identity, so the cascade used to resolve
    /// BOTH — a decision nobody asked for, taken by whoever clicked first.
    /// The cascade is scoped to the ORIGINATOR: the cards the same person
    /// raised still go together.
    #[tokio::test]
    async fn a_member_answer_does_not_release_another_origins_card() {
        let manager = ExecApprovalManager::new();

        let mut mine = persistent_capable_request();
        mine.id = "card-mine".to_string();
        mine.session_key = "telegram:group".to_string();
        mine.grant_key = Some("fp-shared".to_string());
        mine.originator_user_id = Some("alice".to_string());
        let rec = manager.create(&mine, 60_000);
        let (mine_id, mine_rx, mine_timeout) = manager.register_pending(rec);

        let mut also_mine = persistent_capable_request();
        also_mine.id = "card-also-mine".to_string();
        also_mine.session_key = "telegram:group".to_string();
        also_mine.grant_key = Some("fp-shared".to_string());
        also_mine.originator_user_id = Some("alice".to_string());
        let rec = manager.create(&also_mine, 60_000);
        let (also_mine_id, also_mine_rx, also_mine_timeout) = manager.register_pending(rec);

        let mut theirs = persistent_capable_request();
        theirs.id = "card-theirs".to_string();
        theirs.session_key = "telegram:group".to_string();
        theirs.grant_key = Some("fp-shared".to_string());
        theirs.originator_user_id = Some("bob".to_string());
        let rec = manager.create(&theirs, 60_000);
        let (theirs_id, _theirs_rx, _theirs_timeout) = manager.register_pending(rec);

        // Alice answers HER card in the group chat.
        assert_eq!(
            manager
                .resolve_for_channel(&mine_id, ApprovalDecisionType::AllowSession, "alice")
                .0,
            ApprovalResolveOutcome::Resolved {
                decision: ApprovalDecisionType::AllowSession,
            }
        );

        assert_eq!(
            manager
                .await_registered(mine_id, mine_rx, mine_timeout)
                .await
                .decision,
            Some(ApprovalDecisionType::AllowSession)
        );
        assert_eq!(
            manager
                .await_registered(also_mine_id, also_mine_rx, also_mine_timeout)
                .await
                .decision,
            Some(ApprovalDecisionType::AllowSession),
            "the cards the SAME originator raised still go together"
        );

        assert!(
            manager.get_pending(&theirs_id).is_some(),
            "another originator's card must not be released by Alice's answer"
        );
    }

    /// The ORIGINATOR gate belongs to the LOCKED resolution, not to a
    /// snapshot the caller took before it: a channel button answers the card
    /// it was checked against, so a card raised by somebody else stays
    /// pending for its author.
    #[tokio::test]
    async fn a_channel_callback_cannot_answer_another_users_card() {
        let manager = ExecApprovalManager::new();

        let mut alice = persistent_capable_request();
        alice.id = "card-alice".to_string();
        alice.originator_user_id = Some("alice".to_string());
        let rec = manager.create(&alice, 60_000);
        let (id, rx, timeout) = manager.register_pending(rec);

        assert_eq!(
            manager
                .resolve_for_channel(&id, ApprovalDecisionType::AllowSession, "bob")
                .0,
            ApprovalResolveOutcome::WrongOriginator,
            "a channel button may only answer the card its own author raised"
        );
        assert!(
            manager.get_pending(&id).is_some(),
            "the refused card stays pending for its author"
        );

        assert_eq!(
            manager
                .resolve_for_channel(&id, ApprovalDecisionType::AllowSession, "alice")
                .0,
            ApprovalResolveOutcome::Resolved {
                decision: ApprovalDecisionType::AllowSession,
            }
        );
        assert_eq!(
            manager.await_registered(id, rx, timeout).await.decision,
            Some(ApprovalDecisionType::AllowSession)
        );
    }

    /// An approval id is reusable once its card is resolved — so a DELAYED
    /// callback must not answer the NEXT card registered under that id. The
    /// check and the resolution share one lock, so the callback is always
    /// judged against the card that is actually resolved.
    #[tokio::test]
    async fn a_reused_approval_id_is_answered_by_the_card_of_the_current_author() {
        let manager = ExecApprovalManager::new();

        let mut alice = persistent_capable_request();
        alice.id = "shared-id".to_string();
        alice.originator_user_id = Some("alice".to_string());
        let rec = manager.create(&alice, 60_000);
        let (id, rx, timeout) = manager.register_pending(rec);

        // Alice's card is answered and leaves the live set.
        assert_eq!(
            manager
                .resolve_for_channel(&id, ApprovalDecisionType::AllowOnce, "alice")
                .0,
            ApprovalResolveOutcome::Resolved {
                decision: ApprovalDecisionType::AllowOnce,
            }
        );
        assert_eq!(
            manager
                .await_registered(id.clone(), rx, timeout)
                .await
                .decision,
            Some(ApprovalDecisionType::AllowOnce)
        );

        // The id is free again: Bob's card is raised under it.
        let mut bob = persistent_capable_request();
        bob.id = id.clone();
        bob.originator_user_id = Some("bob".to_string());
        let rec = manager.create(&bob, 60_000);
        let (bob_id, bob_rx, bob_timeout) = manager.register_pending(rec);
        assert_eq!(bob_id, id);

        // Alice's delayed callback must not answer BOB's card.
        assert_eq!(
            manager
                .resolve_for_channel(&id, ApprovalDecisionType::AllowSession, "alice")
                .0,
            ApprovalResolveOutcome::WrongOriginator
        );
        assert!(
            manager.get_pending(&id).is_some(),
            "Bob's card stays pending for Bob"
        );

        assert_eq!(
            manager
                .resolve_for_channel(&id, ApprovalDecisionType::AllowSession, "bob")
                .0,
            ApprovalResolveOutcome::Resolved {
                decision: ApprovalDecisionType::AllowSession,
            }
        );
        assert_eq!(
            manager
                .await_registered(bob_id, bob_rx, bob_timeout)
                .await
                .decision,
            Some(ApprovalDecisionType::AllowSession)
        );
    }

    /// The multi-pending guard: with two live cards on one session a bare
    /// `/approve` must resolve NOTHING (FIFO would approve a command the user
    /// may never have read), and an indexed reply must hit exactly the card
    /// it names.
    #[test]
    fn bare_session_resolve_refuses_when_several_cards_pend() {
        let manager = ExecApprovalManager::new();
        let mut first = mock_request();
        first.id = "card-1".to_string();
        first.command = "rm -rf ./build".to_string();
        let rec1 = manager.create(&first, 60_000);
        let session_key = rec1.session_key.clone();
        let (id1, rx1, t1) = manager.register_pending(rec1);

        let mut second = mock_request();
        second.id = "card-2".to_string();
        second.command = "git push --force".to_string();
        let rec2 = manager.create(&second, 60_000);
        let (_id2, _rx2, _t2) = manager.register_pending(rec2);

        // Bare reply → ambiguous listing, oldest first, nothing resolved.
        match manager.resolve_for_session(
            &session_key,
            None,
            ApprovalDecisionType::AllowOnce,
            None,
            None,
        ) {
            SessionResolveOutcome::Ambiguous(cards) => {
                assert_eq!(cards.len(), 2);
                assert_eq!(cards[0], (1, "rm -rf ./build".to_string()));
                assert_eq!(cards[1], (2, "git push --force".to_string()));
            }
            other => panic!("expected Ambiguous, got {other:?}"),
        }
        assert_eq!(manager.list_pending().len(), 2, "nothing was resolved");

        // Out-of-range index re-lists rather than guessing.
        assert!(matches!(
            manager.resolve_for_session(
                &session_key,
                Some(9),
                ApprovalDecisionType::AllowOnce,
                None,
                None,
            ),
            SessionResolveOutcome::Ambiguous(_)
        ));

        // `/approve 1` hits exactly the oldest card and echoes it.
        match manager.resolve_for_session(
            &session_key,
            Some(1),
            ApprovalDecisionType::AllowOnce,
            None,
            None,
        ) {
            SessionResolveOutcome::Resolved { decision, summary } => {
                assert_eq!(decision, ApprovalDecisionType::AllowOnce);
                assert_eq!(summary, "rm -rf ./build");
            }
            other => panic!("expected Resolved, got {other:?}"),
        }
        drop((id1, rx1, t1));
    }

    /// Index-drift regression: a positional reply binds to the listing the
    /// user was SHOWN. After position 1 resolves out of band and a NEW card
    /// arrives, `/approve 2` from the old listing must hit the old
    /// position-2 card — never the newcomer that now occupies live
    /// position 2 (in range, so a live-positional lookup would resolve a
    /// command the user never read).
    #[test]
    fn indexed_reply_binds_to_the_listing_shown_not_live_positions() {
        let manager = ExecApprovalManager::new();
        let mk = |id: &str, cmd: &str| {
            let mut r = mock_request();
            r.id = id.to_string();
            r.command = cmd.to_string();
            r
        };

        let rec_a = manager.create(&mk("card-a", "cmd-a"), 60_000);
        let session_key = rec_a.session_key.clone();
        let (id_a, _rx_a, _ta) = manager.register_pending(rec_a);
        let rec_b = manager.create(&mk("card-b", "cmd-b"), 60_000);
        let (_id_b, _rx_b, _tb) = manager.register_pending(rec_b);

        // The listing the user reads: [1=a, 2=b] (snapshotted).
        assert!(matches!(
            manager.resolve_for_session(
                &session_key,
                None,
                ApprovalDecisionType::AllowOnce,
                None,
                None,
            ),
            SessionResolveOutcome::Ambiguous(_)
        ));

        // Card a resolves out of band (button / Panel resolve by exact id)…
        assert!(manager.resolve(&id_a, ApprovalDecisionType::AllowOnce, None));
        // …and a NEW card c arrives, occupying live position 2.
        let rec_c = manager.create(&mk("card-c", "cmd-c"), 60_000);
        let (_id_c, _rx_c, _tc) = manager.register_pending(rec_c);

        // `/approve 2` from the OLD listing resolves b — what the user read.
        match manager.resolve_for_session(
            &session_key,
            Some(2),
            ApprovalDecisionType::AllowOnce,
            None,
            None,
        ) {
            SessionResolveOutcome::Resolved { summary, .. } => assert_eq!(summary, "cmd-b"),
            other => panic!("expected Resolved(cmd-b), got {other:?}"),
        }

        // `/approve 1` addresses the already-resolved a → fresh listing (c
        // alone), nothing resolved.
        match manager.resolve_for_session(
            &session_key,
            Some(1),
            ApprovalDecisionType::AllowOnce,
            None,
            None,
        ) {
            SessionResolveOutcome::Ambiguous(cards) => {
                assert_eq!(cards, vec![(1, "cmd-c".to_string())]);
            }
            other => panic!("expected re-list, got {other:?}"),
        }

        // The fresh listing re-snapshotted — `/approve 1` now hits c.
        match manager.resolve_for_session(
            &session_key,
            Some(1),
            ApprovalDecisionType::AllowOnce,
            None,
            None,
        ) {
            SessionResolveOutcome::Resolved { summary, .. } => assert_eq!(summary, "cmd-c"),
            other => panic!("expected Resolved(cmd-c), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn register_pending_sweeps_orphaned_expired_entries() {
        // An entry whose waiter future was dropped never reaches
        // `await_registered`'s removal; the next registration must evict it.
        let manager = ExecApprovalManager::new();

        let mut stale = mock_request();
        stale.id = "stale-entry".to_string();
        let record = manager.create(&stale, 1); // 1ms lifetime
        let (stale_id, rx, _timeout) = manager.register_pending(record);
        drop(rx); // waiter abandoned — simulates an aborted agent run

        // Let the 1ms lifetime elapse for real before the sweeping call, so
        // the eviction never races the clock.
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;

        // Next registration sweeps the expired orphan.
        let record2 = manager.create(&mock_request(), 60_000);
        let (live_id, _rx2, _t2) = manager.register_pending(record2);

        assert!(manager.get_pending(&stale_id).is_none(), "orphan evicted");
        assert!(manager.get_pending(&live_id).is_some(), "live entry kept");
    }

    /// A request carrying a session-grant identity (`grant_key`), as the
    /// bridge/operator requester stamp it from `ApprovalAction::grant_key`.
    fn keyed_request(id: &str, session: &str, grant_key: Option<&str>) -> ApprovalRequest {
        let mut r = mock_request();
        r.id = id.to_string();
        r.session_key = session.to_string();
        r.grant_key = grant_key.map(str::to_string);
        r
    }

    /// ① The concurrent-subagent case: two identical calls each parked a card
    /// before the user answered the first. A session-level grant on one card
    /// must resolve the other through the same internal path a manual resolve
    /// takes (mirrors kimi-cli `approval.py`'s session-approval fan-out).
    #[tokio::test]
    async fn session_grant_cascades_to_same_action_pending_cards() {
        let manager = ExecApprovalManager::new();
        let rec_a = manager.create(&keyed_request("c-a", "s1", Some("k1")), 60_000);
        let rec_b = manager.create(&keyed_request("c-b", "s1", Some("k1")), 60_000);
        let (id_a, _rx_a, _t_a) = manager.register_pending(rec_a);
        let (id_b, rx_b, t_b) = manager.register_pending(rec_b);

        assert!(manager.resolve(&id_a, ApprovalDecisionType::AllowSession, None));

        let cascaded = manager.await_registered(id_b, rx_b, t_b).await;
        assert_eq!(
            cascaded.decision,
            Some(ApprovalDecisionType::AllowSession),
            "the identical pending card must inherit the session grant"
        );
    }

    /// A cascade must not widen a sibling card: the decision was clamped to
    /// the ANSWERED card's tiers, and a sibling may have been raised with a
    /// narrower ceiling (an operator-tier card offering the persistent tier
    /// parked beside an ordinary card at the session ceiling). The sibling's
    /// own record must state a tier its card offered.
    #[tokio::test]
    async fn a_cascade_never_widens_a_sibling_beyond_its_own_ceiling() {
        let manager = ExecApprovalManager::new();
        let mut wide = keyed_request("w-a", "s1", Some("k1"));
        wide.allowed_decisions = crate::exec::allowed_decisions::with_persistent();
        let mut narrow = keyed_request("n-a", "s1", Some("k1"));
        narrow.allowed_decisions = crate::exec::allowed_decisions::session_max();
        let (id_wide, _rx_wide, _t_wide) = manager.register_pending(manager.create(&wide, 60_000));
        let (id_narrow, rx_narrow, t_narrow) =
            manager.register_pending(manager.create(&narrow, 60_000));

        assert!(manager.resolve(&id_wide, ApprovalDecisionType::AllowAlways, None));

        let cascaded = manager
            .await_registered(id_narrow, rx_narrow, t_narrow)
            .await;
        assert_eq!(
            cascaded.decision,
            Some(ApprovalDecisionType::AllowSession),
            "the sibling offered no persistent tier, so the cascade must not hand it one"
        );
    }

    /// ②③ A session grant is scoped to (session, action): a different
    /// `grant_key` in the same session and the same `grant_key` in a different
    /// session must both stay pending.
    #[tokio::test]
    async fn session_grant_does_not_cross_action_or_session() {
        let manager = ExecApprovalManager::new();
        let rec_a = manager.create(&keyed_request("x-a", "s1", Some("k1")), 60_000);
        let rec_b = manager.create(&keyed_request("x-b", "s1", Some("k2")), 60_000);
        let rec_c = manager.create(&keyed_request("x-c", "s2", Some("k1")), 60_000);
        let (id_a, _rx_a, _t_a) = manager.register_pending(rec_a);
        let (id_b, _rx_b, _t_b) = manager.register_pending(rec_b);
        let (id_c, _rx_c, _t_c) = manager.register_pending(rec_c);

        assert!(manager.resolve(&id_a, ApprovalDecisionType::AllowSession, None));

        for id in [&id_b, &id_c] {
            assert!(
                manager.get_pending(id).is_some(),
                "{id} must not be resolved by an unrelated session grant"
            );
        }
    }

    /// ④ Records with no action identity (`grant_key: None` — bare route
    /// escalations, cluster node approvals) never cascade, even when two of
    /// them share a session.
    #[tokio::test]
    async fn none_grant_key_never_cascades() {
        let manager = ExecApprovalManager::new();
        let rec_a = manager.create(&keyed_request("n-a", "s1", None), 60_000);
        let rec_b = manager.create(&keyed_request("n-b", "s1", None), 60_000);
        let (id_a, _rx_a, _t_a) = manager.register_pending(rec_a);
        let (id_b, _rx_b, _t_b) = manager.register_pending(rec_b);

        assert!(manager.resolve(&id_a, ApprovalDecisionType::AllowSession, None));

        assert!(
            manager.get_pending(&id_b).is_some(),
            "a None grant_key must never inherit a session grant"
        );
    }

    /// ⑤ `AllowOnce` covers one invocation by definition and may not resolve a
    /// sibling card.
    #[tokio::test]
    async fn allow_once_does_not_cascade() {
        let manager = ExecApprovalManager::new();
        let rec_a = manager.create(&keyed_request("d-a", "s1", Some("k1")), 60_000);
        let rec_b = manager.create(&keyed_request("d-b", "s1", Some("k1")), 60_000);
        let (id_a, _rx_a, _t_a) = manager.register_pending(rec_a);
        let (id_b, _rx_b, _t_b) = manager.register_pending(rec_b);

        assert!(manager.resolve(&id_a, ApprovalDecisionType::AllowOnce, None));

        assert!(
            manager.get_pending(&id_b).is_some(),
            "AllowOnce must not cascade to a sibling pending card"
        );
    }

    /// ⑥ A refusal reaches the identical cards parked beside it, carrying the
    /// human's own words.
    ///
    /// The mirror of `session_grant_cascades_to_same_action_pending_cards`, and
    /// it used to be asserted the other way round. What settled it is that the
    /// denial ledger already treats a refusal as being about the ACTION — the
    /// next identical call is auto-refused with no card — so leaving the
    /// already-parked twin out made the coverage of one "no" depend on a race
    /// between the sibling's ledger check and the human's click. It also cost
    /// the user real damage: every extra card they dismissed was another
    /// refusal counted by the brute-force breaker.
    #[tokio::test]
    async fn a_refusal_reaches_the_identical_cards_parked_beside_it() {
        let manager = ExecApprovalManager::new();
        let rec_a = manager.create(&keyed_request("r-a", "s1", Some("k1")), 60_000);
        let rec_b = manager.create(&keyed_request("r-b", "s1", Some("k1")), 60_000);
        let rec_c = manager.create(&keyed_request("r-c", "s1", Some("k2")), 60_000);
        let (id_a, _rx_a, _t_a) = manager.register_pending(rec_a);
        let (id_b, rx_b, t_b) = manager.register_pending(rec_b);
        let (id_c, _rx_c, _t_c) = manager.register_pending(rec_c);

        assert!(manager.resolve_with_reason(
            &id_a,
            ApprovalDecisionType::Deny,
            None,
            Some("not on production".to_string()),
        ));

        let cascaded = manager.await_registered(id_b, rx_b, t_b).await;
        assert_eq!(cascaded.decision, Some(ApprovalDecisionType::Deny));
        assert_eq!(
            cascaded.deny_reason.as_deref(),
            Some("not on production"),
            "a sibling refused by cascade must reach the model with the same instruction"
        );

        // A different action in the same session is untouched — the cascade is
        // keyed on the action, never on the session alone.
        assert!(
            manager
                .get_pending(&id_c)
                .expect("still pending")
                .record
                .deny_reason
                .is_none(),
            "a different action in the same session must not be stamped by the cascade"
        );
    }

    /// The cascade also fires on the session-addressed path (`/approve
    /// session` text reply), not only on by-id resolves.
    #[tokio::test]
    async fn session_grant_cascades_via_resolve_for_session() {
        let manager = ExecApprovalManager::new();
        let rec_a = manager.create(&keyed_request("f-a", "s1", Some("k1")), 60_000);
        let rec_b = manager.create(&keyed_request("f-b", "s1", Some("k1")), 60_000);
        let (_id_a, _rx_a, _t_a) = manager.register_pending(rec_a);
        let (id_b, rx_b, t_b) = manager.register_pending(rec_b);

        // Two live cards on one session: a bare reply is ambiguous, but it
        // snapshots the listing…
        assert!(matches!(
            manager.resolve_for_session("s1", None, ApprovalDecisionType::AllowSession, None, None),
            SessionResolveOutcome::Ambiguous(_)
        ));
        // …which the indexed reply then addresses.
        assert!(matches!(
            manager.resolve_for_session(
                "s1",
                Some(1),
                ApprovalDecisionType::AllowSession,
                None,
                None,
            ),
            SessionResolveOutcome::Resolved {
                decision: ApprovalDecisionType::AllowSession,
                ..
            }
        ));

        let cascaded = manager.await_registered(id_b, rx_b, t_b).await;
        assert_eq!(
            cascaded.decision,
            Some(ApprovalDecisionType::AllowSession),
            "an indexed /approve session must cascade to the identical card"
        );
    }

    /// The `resolve_for_session` originator gate (the group-chat / paired-chat
    /// bypass guard commented above at the `if let Some(ref expected)` block):
    /// a record raised with a known originator resolves via the
    /// session/text-reply path ONLY for that user. Historically fed only by a
    /// channel's raw sender id (`ChannelApprovalBridgeAdapter`); as of
    /// `teams::broadcast::member_run_metadata`, a group-chat member run now
    /// stamps this same field from the room's speaker
    /// (`scope::current_room_author()`), so this gate also protects a
    /// member's parked tool call from being resolved by a DIFFERENT human in
    /// the same room.
    #[tokio::test]
    async fn resolve_for_session_originator_gate_rejects_non_originator_and_admits_the_speaker() {
        let manager = ExecApprovalManager::new();
        let mut req = mock_request();
        req.originator_user_id = Some("u-bob".to_string());
        let record = manager.create(&req, 60_000);
        let session_key = record.session_key.clone();
        let (id, rx, timeout) = manager.register_pending(record);

        // u-carol (not the originator) cannot resolve by session/text-reply —
        // the entry is left untouched (still live), not consumed.
        assert!(matches!(
            manager.resolve_for_session(
                &session_key,
                None,
                ApprovalDecisionType::AllowOnce,
                Some("u-carol".to_string()),
                None,
            ),
            SessionResolveOutcome::NothingPending
        ));
        assert!(
            manager.get_pending(&id).is_some(),
            "a non-originator's refused resolve must not have touched the entry"
        );

        // u-bob (the originator) resolves it normally.
        assert!(matches!(
            manager.resolve_for_session(
                &session_key,
                None,
                ApprovalDecisionType::AllowOnce,
                Some("u-bob".to_string()),
                None,
            ),
            SessionResolveOutcome::Resolved {
                decision: ApprovalDecisionType::AllowOnce,
                ..
            }
        ));

        let resolved = manager.await_registered(id, rx, timeout).await;
        assert_eq!(resolved.decision, Some(ApprovalDecisionType::AllowOnce));
    }

    /// The `None`-originator side of the same gate: a record that carries no
    /// originator (legacy record, or any non-channel/non-team caller) keeps
    /// the pre-originator behaviour — the gate is a no-op and any
    /// `resolved_by` succeeds. This is also the arm that covers admin/operator
    /// resolution for THIS gate specifically: an operator resolving via
    /// `exec.approval.resolve` never goes through `resolve_for_session` at
    /// all (that RPC calls `resolve_with_reason` directly — see
    /// `gateway::handlers::exec_approvals::handle_approval_resolve` — and its
    /// own admission gate, `approval_addressable_by_caller`, short-circuits
    /// `true` for a non-member caller before ever looking at
    /// `originator_user_id`; already covered by
    /// `an_operator_still_sees_a_members_parked_approval` in
    /// `gateway::handlers::exec_approvals`, unchanged by this task).
    #[tokio::test]
    async fn resolve_for_session_originator_gate_is_a_noop_with_no_originator() {
        let manager = ExecApprovalManager::new();
        let record = manager.create(&mock_request(), 60_000);
        let session_key = record.session_key.clone();
        let (id, rx, timeout) = manager.register_pending(record);

        assert!(matches!(
            manager.resolve_for_session(
                &session_key,
                None,
                ApprovalDecisionType::AllowOnce,
                Some("anyone".to_string()),
                None,
            ),
            SessionResolveOutcome::Resolved {
                decision: ApprovalDecisionType::AllowOnce,
                ..
            }
        ));
        let resolved = manager.await_registered(id, rx, timeout).await;
        assert_eq!(resolved.decision, Some(ApprovalDecisionType::AllowOnce));
    }

    /// `retire_pending` removes a live entry without stamping a decision and
    /// without cascading — the bridge uses this on a delivery failure (the
    /// card never reached anyone) so a transient channel hiccup is not
    /// misfiled as a `UserRejected` denial by the brute-force breaker.
    #[tokio::test]
    async fn dropping_a_pending_ordinary_wait_removes_its_registration() {
        let manager = ExecApprovalManager::new();
        let (id, rx, timeout) = manager.register_pending(manager.create(&mock_request(), 60_000));
        let mut wait = Box::pin(manager.await_registered(id.clone(), rx, timeout));
        assert!(std::future::Future::poll(
            wait.as_mut(),
            &mut std::task::Context::from_waker(std::task::Waker::noop())
        )
        .is_pending());
        assert!(manager.pending.read().unwrap().contains_key(&id));

        drop(wait);
        assert!(!manager.pending.read().unwrap().contains_key(&id));
    }

    #[tokio::test]
    async fn retire_pending_removes_live_entry_without_stamping_decision() {
        let manager = ExecApprovalManager::new();
        let record = manager.create(&mock_request(), 60_000);
        let (id, rx, timeout) = manager.register_pending(record);

        assert!(manager.retire_pending(&id));
        assert!(
            manager.get_pending(&id).is_none(),
            "retired entry must not be listable"
        );

        let resolved = manager.await_registered(id, rx, timeout).await;
        assert_eq!(
            resolved.decision, None,
            "a retired entry wakes its waiter with None, not a stamped decision"
        );
        assert_eq!(
            resolved.deny_reason, None,
            "a retire must not stamp a deny_reason (no Deny ever happened)"
        );
    }

    /// Regression for the cascade-on-delivery-failure bug: a `Deny` stamped by
    /// the bridge when the channel refused to deliver would cascade to every
    /// OTHER live pending card with the same `grant_key`, and those cascaded
    /// `Deny` outcomes flow into `DenialLedger::record_denial` as
    /// `UserRejected`. `retire_pending` must not cascade.
    #[tokio::test]
    async fn retire_pending_does_not_cascade_to_identical_sibling_cards() {
        let manager = ExecApprovalManager::new();
        let rec_a = manager.create(&keyed_request("rcv-a", "s1", Some("k1")), 60_000);
        let rec_b = manager.create(&keyed_request("rcv-b", "s1", Some("k1")), 60_000);
        let (id_a, _rx_a, _t_a) = manager.register_pending(rec_a);
        let (id_b, rx_b, t_b) = manager.register_pending(rec_b);

        // Retiring a (simulating a delivery failure on a) must NOT resolve b.
        assert!(manager.retire_pending(&id_a));
        assert!(
            manager.get_pending(&id_b).is_some(),
            "sibling card must still be pending — retire must not cascade"
        );
        assert!(
            manager
                .get_pending(&id_b)
                .expect("still pending")
                .record
                .deny_reason
                .is_none(),
            "sibling card must not be stamped with a denial"
        );

        // And b remains resolvable the normal way afterwards.
        assert!(manager.resolve(&id_b, ApprovalDecisionType::AllowOnce, None));
        let resolved = manager.await_registered(id_b, rx_b, t_b).await;
        assert_eq!(resolved.decision, Some(ApprovalDecisionType::AllowOnce));
    }

    /// `retire_pending` is idempotent on a dead/already-resolved entry: the
    /// bridge may call it twice if a delivery succeeds-then-fails across
    /// transports, and the second call must be a no-op false.
    #[tokio::test]
    async fn retire_pending_is_a_noop_for_dead_or_unknown_ids() {
        let manager = ExecApprovalManager::new();
        assert!(!manager.retire_pending("does-not-exist"));

        let record = manager.create(&mock_request(), 60_000);
        let (id, _rx, _timeout) = manager.register_pending(record);
        assert!(manager.retire_pending(&id));
        // Second call on the now-retired id.
        assert!(!manager.retire_pending(&id));

        // Resolved (decision stamped) entries are also no-op false.
        let record2 = manager.create(&mock_request(), 60_000);
        let (id2, _rx2, _t2) = manager.register_pending(record2);
        assert!(manager.resolve(&id2, ApprovalDecisionType::AllowOnce, None));
        assert!(!manager.retire_pending(&id2));
    }
}
