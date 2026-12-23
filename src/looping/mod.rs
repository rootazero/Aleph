//! Session loops, scheduling bounds, and durable control state.

pub(crate) mod batch;
pub mod control;
pub(crate) mod monitor;
pub mod runtime;
pub(crate) mod schedule;
mod store;
pub mod task_events;
pub mod types;
pub mod wakeups;
pub(crate) mod workflow;

pub use store::{LoopStore, StoredLoop};
pub use types::{Cadence, LoopState, LoopStatus};

use crate::capability::{CapabilitySlot, MissingSemantics, SlotStatus};
use crate::error::Result;
use crate::sync_primitives::Arc;

/// Outcome of [`LoopRegistry::transition`] — the single atomic lifecycle move
/// (`pause` / `resume` / `stop`) every caller goes through, so the legality
/// matrix lives in exactly one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransitionOutcome {
    /// The loop moved to the requested status; `from` is what it was.
    Applied { from: LoopStatus },
    /// The loop exists but the move is illegal or a no-op (already there, or
    /// resuming a terminal `Stopped`). `current` is what it actually is, so the
    /// caller can report the truth instead of a generic failure.
    Refused { current: LoopStatus },
    /// No loop registered for this session at all.
    Missing,
}

/// The session-keyed loop authority. Every transition commits to SQLite.
pub struct LoopRegistry {
    store: LoopStore,
}

#[cfg(test)]
impl Default for LoopRegistry {
    fn default() -> Self {
        Self {
            store: LoopStore::in_memory().expect("open test loop store"),
        }
    }
}

impl LoopRegistry {
    pub fn with_store(store: LoopStore) -> Result<Self> {
        // Validate the current persisted rows before offering the authority to callers.
        store.list()?;
        Ok(Self { store })
    }

    pub fn try_put(
        &self,
        state: LoopState,
        expected_revision: Option<u64>,
    ) -> Result<Option<StoredLoop>> {
        self.store.replace(state, expected_revision)
    }

    #[cfg(test)]
    pub fn put(&self, state: LoopState) {
        self.store
            .put_for_test(&state)
            .expect("write test loop state");
    }

    pub fn read(&self, session_id: &str) -> Result<Option<StoredLoop>> {
        self.store.get(session_id)
    }

    #[must_use]
    pub fn get(&self, session_id: &str) -> Option<LoopState> {
        log_store_failure(self.read(session_id), None).map(|row| row.state)
    }

    #[must_use]
    pub fn get_active(&self, session_id: &str) -> Option<LoopState> {
        self.get(session_id).filter(LoopState::is_active)
    }

    #[must_use]
    pub fn list_all(&self) -> Vec<LoopState> {
        log_store_failure(self.store.list(), Vec::new())
            .into_iter()
            .map(|row| row.state)
            .collect()
    }

    /// The one atomic lifecycle move: `pause`, `resume` and every flavour of
    /// `stop` (tool, cap, failure, session retirement, agent deletion) go
    /// through here instead of the `get` → mutate → `put` shape they each used
    /// to spell out. Two things that used to be re-derived per call site are now
    /// invariants of the type:
    ///
    /// 1. **Legality.** `Stopped` is terminal — only `start` (a fresh `put`)
    ///    leaves it, so resuming one is `Refused`, not a silent resurrection.
    ///    `Paused` is reachable only from `Active`, `Active` only from `Paused`.
    ///    A move to the status a loop already has is `Refused` too, so callers
    ///    can report "already stopped" honestly.
    /// 2. **Wake hygiene.** Leaving `Active` clears unadmitted wake records
    ///    while preserving event reasons on pause. An admitted wake remains
    ///    tied to its durable origin and is settled by its execution path.
    ///
    /// `reason` is stored as the loop's `stop_reason` (the "why it is not
    /// ticking" note surfaced by `status`/`list`) for the quiet states, and
    /// cleared on a resume — a running loop has no stop reason.
    pub fn transition(
        &self,
        session_id: &str,
        to: LoopStatus,
        reason: Option<String>,
    ) -> TransitionOutcome {
        self.transition_inner(session_id, None, to, reason)
    }

    /// [`Self::transition`] fenced to ONE loop incarnation: the move applies
    /// only when the live row's [`LoopState::instance`] equals `instance`,
    /// checked under the same lock as the write. A stale tick (one claimed for
    /// a loop that has since been stopped and restarted) therefore cannot stop
    /// or pause the REPLACEMENT loop. A different incarnation answers
    /// [`TransitionOutcome::Refused`] carrying the live status and writes
    /// nothing; callers act on `Applied` only (clear the welded strategy,
    /// notify the origin).
    ///
    /// Same-incarnation moves (pause+resume, field update, a paused loop being
    /// stopped by a failure) keep the instance, so they stay legal under the
    /// ordinary legality matrix. Every continuation-side lifecycle move in
    /// `execution_engine/execute.rs` uses this form; the unbound
    /// [`Self::transition`] is for user-initiated verbs, which act on whatever
    /// loop is live.
    pub fn transition_for(
        &self,
        session_id: &str,
        instance: u64,
        to: LoopStatus,
        reason: Option<String>,
    ) -> TransitionOutcome {
        self.transition_inner(session_id, Some(instance), to, reason)
    }

    fn transition_inner(
        &self,
        session_id: &str,
        expected_instance: Option<u64>,
        to: LoopStatus,
        reason: Option<String>,
    ) -> TransitionOutcome {
        let result = self.store.change(session_id, |current| {
            transition_row(current, expected_instance, to, reason)
        });
        log_store_failure(result, TransitionOutcome::Missing)
    }

    pub(crate) fn transition_at_revision(
        &self,
        session_id: &str,
        revision: u64,
        to: LoopStatus,
        reason: Option<String>,
    ) -> Result<Option<TransitionOutcome>> {
        self.store
            .change_at_revision(session_id, Some(revision), |current| {
                transition_row(current, None, to, reason)
            })
    }

    pub(crate) fn list_rows(&self) -> Result<Vec<StoredLoop>> {
        self.store.list()
    }

    fn list_runtime_rows(&self) -> Result<Vec<StoredLoop>> {
        self.store.list_runtime()
    }

    /// Kill switch: stop every loop that is still running or merely paused,
    /// across ALL sessions, under ONE lock guard. Returns the session keys
    /// actually stopped (already-stopped loops are left untouched and omitted),
    /// so the caller can clear each one's welded strategy and report a truthful
    /// count.
    ///
    /// The bulk sibling of [`Self::transition`] and the incident-response
    /// counterpart to `list_all`: before this, a loop started on one channel was
    /// *visible* from anywhere (`loop(action='list')`) but only stoppable from
    /// its own session, so "stop everything" was not expressible in
    /// conversation at all (R6 one core many channels / R8 chat IS the admin
    /// panel).
    pub fn stop_all(&self, reason: &str) -> Vec<String> {
        let result = self.store.change_all(|states| {
            let mut stopped = Vec::new();
            for state in states
                .iter_mut()
                .filter(|state| state.status != LoopStatus::Stopped)
            {
                *state = state
                    .clone()
                    .with_status(LoopStatus::Stopped)
                    .with_stop_reason(Some(reason.to_owned()));
                stopped.push(state.session_id.clone());
            }
            stopped
        });
        log_store_failure(result, Vec::new())
    }

    /// Deactivation freeze (spec §10): pause every loop OWNED BY `user_id`
    /// that is still running or merely paused (mirrors [`Self::stop_all`]'s
    /// scan), going through [`Self::transition`] — THE single atomic
    /// lifecycle move (CLAUDE.md A4) — instead of hand-rolling a second one.
    /// Returns the count actually paused (a loop already `Paused` reports
    /// `Refused` from `transition` and is not counted, mirroring `stop_all`'s
    /// "already-stopped loops are left untouched and omitted").
    ///
    /// The owner half of the predicate is
    /// [`aleph_protocol::users::owned_by`], shared with the three sibling
    /// sweeps and with [`Self::count_owned_by`] — a legacy loop with
    /// `owner_user_id: None` belongs to nobody and is never swept. One-way
    /// freeze: reactivating the user does not auto-resume its loops (spec is
    /// silent on auto-resume).
    ///
    /// The status half is NOT shared with the counter, deliberately: this
    /// reports what the freeze CHANGED, the counter reports what the
    /// principal OWNS. See [`Self::count_owned_by`].
    pub fn pause_all_owned_by(&self, user_id: &str) -> usize {
        let reason = format!("Account '{user_id}' was deactivated — pursuit frozen.");
        let result = self.store.change_all(|states| {
            let mut applied = 0;
            for state in states.iter_mut().filter(|state| {
                state.status != LoopStatus::Stopped
                    && aleph_protocol::users::owned_by(state.owner_user_id.as_deref(), user_id)
            }) {
                applied += usize::from(state.status == LoopStatus::Active);
                *state = state
                    .clone()
                    .with_status(LoopStatus::Paused)
                    .with_stop_reason(Some(reason.clone()));
            }
            applied
        });
        log_store_failure(result, 0)
    }

    /// How many loops `user_id` OWNS — the read-only counterpart of
    /// [`Self::pause_all_owned_by`], and the loops leg of `users.get`'s
    /// dossier.
    ///
    /// Same owner predicate ([`aleph_protocol::users::owned_by`]), a
    /// **deliberately different** status filter: the freeze counts only loops
    /// it moved out of `Active`; this counts every loop she owns, `Stopped`
    /// ones included. Reusing the freeze's status filter here would hide the
    /// stopped loops the operator is about to leave without an owner.
    #[must_use]
    pub fn count_owned_by(&self, user_id: &str) -> usize {
        self.list_all()
            .iter()
            .filter(|l| aleph_protocol::users::owned_by(l.owner_user_id.as_deref(), user_id))
            .count()
    }

    /// Atomically commit a tool-side field update to an adjustable loop under
    /// one lock guard. It preserves the live lifecycle, ownership, admitted
    /// counts, token settlements, and wake records while applying editable
    /// fields from the tool snapshot.
    ///
    /// A concurrent admission or settlement may update those durable fields
    /// while the tool is processing an update. Re-reading them under the same
    /// guard prevents a stale snapshot from losing accounting or a wake. A
    /// reschedule clears only unadmitted wakes and updates the canonical
    /// `next_wake_ms`; an admitted wake continues under its existing authority.
    ///
    /// A paused loop IS updatable — re-pacing while quiet is what pause is for —
    /// so the live status and stop reason must survive this field update.
    #[must_use]
    pub fn commit_field_update(&self, next: LoopState, reschedule: bool) -> bool {
        log_store_failure(
            self.commit_field_update_inner(next, reschedule, None, false),
            false,
        )
    }

    pub(crate) fn commit_field_update_with_budget_confirmation(
        &self,
        next: LoopState,
        reschedule: bool,
        revision: Option<u64>,
        confirm_token_budget: bool,
    ) -> Result<bool> {
        self.commit_field_update_inner(next, reschedule, revision, confirm_token_budget)
    }

    fn commit_field_update_inner(
        &self,
        next: LoopState,
        reschedule: bool,
        expected_revision: Option<u64>,
        confirm_token_budget: bool,
    ) -> Result<bool> {
        let session_id = next.session_id.clone();
        let update = |slot: &mut Option<LoopState>| {
            match slot.as_ref() {
                Some(live) if live.is_adjustable() && live.instance == next.instance => {
                    let (status, stop_reason) = (live.status, live.stop_reason.clone());
                    let (owner_user_id, scope_id) =
                        (live.owner_user_id.clone(), live.scope_id.clone());
                    let telecom_origin = live.telecom_origin.clone();
                    let instance = live.instance;
                    let mut next = next;
                    next.iterations_used = live.iterations_used;
                    next.settled_tokens = live.settled_tokens;
                    next.token_budget_needs_confirmation = if confirm_token_budget {
                        false
                    } else {
                        live.token_budget_needs_confirmation
                    };
                    next.next_wake_ms = if reschedule {
                        next.next_wake_ms
                    } else {
                        live.next_wake_ms
                    };
                    next.wakeup = live.wakeup.clone();
                    next.deferred_wake = live.deferred_wake.clone();
                    next.last_wake = live.last_wake.clone();
                    next.owner_user_id = owner_user_id;
                    next.agent_binding.clone_from(&live.agent_binding);
                    next.scope_id = scope_id;
                    next.telecom_origin = telecom_origin;
                    next.inherited_mode = live.inherited_mode;
                    next.instance = instance;
                    if reschedule && next.creator_principal.is_some() {
                        let same_sources = next.task_watch == live.task_watch
                            && next.process_watch == live.process_watch
                            && next.workflow_watch == live.workflow_watch
                            && next.batch_watch == live.batch_watch;
                        invalidate_wakes(&mut next, same_sources);
                    }
                    // A tool snapshot cannot make an already exhausted durable
                    // budget or iteration cap adjustable again.
                    if next
                        .token_budget
                        .is_some_and(|budget| next.settled_tokens > budget)
                        || next
                            .max_iterations
                            .is_some_and(|max| next.iterations_used >= max)
                    {
                        return false;
                    }
                    *slot = Some(next.with_status(status).with_stop_reason(stop_reason));
                    true
                }
                _ => false,
            }
        };
        match expected_revision {
            Some(revision) => self
                .store
                .change_at_revision(&session_id, Some(revision), update)
                .map(|updated| updated.unwrap_or(false)),
            None => self.store.change(&session_id, update),
        }
    }
}

fn transition_row(
    current: &mut Option<LoopState>,
    expected_instance: Option<u64>,
    to: LoopStatus,
    reason: Option<String>,
) -> TransitionOutcome {
    let Some(live) = current.as_ref() else {
        return TransitionOutcome::Missing;
    };
    let from = live.status;
    let legal = matches!(
        (from, to),
        (LoopStatus::Active, LoopStatus::Paused | LoopStatus::Stopped)
            | (LoopStatus::Paused, LoopStatus::Active | LoopStatus::Stopped)
    );
    if !legal || expected_instance.is_some_and(|instance| live.instance != instance) {
        return TransitionOutcome::Refused { current: from };
    }
    let mut next = if to == LoopStatus::Active {
        live.clone()
    } else {
        let mut next = live.clone();
        invalidate_wakes(&mut next, to == LoopStatus::Paused);
        next
    }
    .with_status(to);
    if next.creator_principal.is_some() {
        match to {
            LoopStatus::Active => {
                let now = crate::session::events::now_ms() as u64;
                if !matches!(next.cadence, Cadence::ModelPaced { .. })
                    || next.next_wake_ms.is_none_or(|due| due <= now)
                {
                    next.next_wake_ms =
                        schedule::next_after(&next.cadence, next.created_at_ms, now);
                }
            }
            LoopStatus::Paused => {}
            LoopStatus::Stopped => next.next_wake_ms = None,
        }
    }
    next.stop_reason = if to == LoopStatus::Active {
        None
    } else {
        reason
    };
    *current = Some(next);
    TransitionOutcome::Applied { from }
}

fn invalidate_wakes(state: &mut LoopState, preserve_events: bool) {
    let pending = state
        .wakeup
        .as_ref()
        .is_some_and(|wake| wake.admitted_at_ms.is_none())
        .then(|| state.wakeup.take())
        .flatten();
    let deferred = state.deferred_wake.take();
    if preserve_events {
        for reason in pending
            .into_iter()
            .chain(deferred)
            .flat_map(|wake| wake.reasons)
        {
            if !matches!(reason, wakeups::WakeReason::Schedule { .. }) {
                wakeups::record(state, reason);
            }
        }
    }
}

fn log_store_failure<T>(result: Result<T>, fallback: T) -> T {
    match result {
        Ok(value) => value,
        Err(error) => {
            tracing::error!(%error, "loop storage operation failed");
            fallback
        }
    }
}

/// Process-global registry. Initialized once at daemon boot
/// (`constructor.rs`); `None` until then so tests / early-boot read as "no
/// loop subsystem" and durable wake handling remains unmounted.
///
/// `execute.rs`'s loop execution uses durable wake origins and settlement; an
/// uninstalled registry remains a consumer-defined absence.
static GLOBAL: CapabilitySlot<Arc<LoopRegistry>> =
    CapabilitySlot::new("looping/registry", MissingSemantics::ConsumerDecides);

/// The handle above, type-erased for the roster — see
/// [`crate::spend::global_ledger_slot`] for why this shape.
pub(crate) const fn global_slot() -> &'static dyn SlotStatus {
    &GLOBAL
}

/// Install the global registry at boot. Idempotent.
pub fn init_global(registry: Arc<LoopRegistry>) {
    let _ = GLOBAL.install(registry);
}

/// Read the global registry, if initialized.
#[must_use]
pub fn global() -> Option<Arc<LoopRegistry>> {
    GLOBAL.get().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::looping::types::{Cadence, LoopState, LoopStatus};

    fn st(sess: &str) -> LoopState {
        LoopState::new(sess, "p", Cadence::Fixed { interval_ms: 1000 }, 0)
    }

    #[test]
    fn durable_registry_reloads_state_and_fences_a_replaced_instance() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("loops.db");
        let reg = LoopRegistry::with_store(LoopStore::open(&path).unwrap()).unwrap();
        let original = reg.try_put(st("session"), None).unwrap().unwrap();
        drop(reg);

        let reg = LoopRegistry::with_store(LoopStore::open(&path).unwrap()).unwrap();
        let observed = reg.read("session").unwrap().unwrap();
        assert_eq!(observed, original);
        let replacement = reg
            .try_put(st("session"), Some(original.revision))
            .unwrap()
            .unwrap();
        assert!(replacement.revision > original.revision);
        assert_ne!(replacement.state.instance, original.state.instance);
        assert!(reg
            .try_put(st("session"), Some(original.revision))
            .unwrap()
            .is_none());
        assert_eq!(reg.read("session").unwrap(), Some(replacement));
    }

    #[test]
    fn put_then_get_returns_state() {
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        assert_eq!(reg.get("a").unwrap().session_id, "a");
        assert!(reg.get("missing").is_none());
    }

    #[test]
    fn put_overwrites_same_session() {
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        let mut updated = st("a");
        updated.iterations_used = 1;
        reg.put(updated);
        assert_eq!(reg.get("a").unwrap().iterations_used, 1);
    }

    #[test]
    fn list_all_returns_every_session_regardless_of_status() {
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        reg.put(st("b").with_status(LoopStatus::Stopped));
        reg.put(st("c"));
        let all = reg.list_all();
        assert_eq!(
            all.len(),
            3,
            "one row per session, active and stopped alike"
        );
        let ids: std::collections::HashSet<_> = all.iter().map(|l| l.session_id.as_str()).collect();
        assert!(ids.contains("a") && ids.contains("b") && ids.contains("c"));
        assert!(
            LoopRegistry::default().list_all().is_empty(),
            "empty registry"
        );
    }

    #[test]
    fn get_active_filters_stopped() {
        let reg = LoopRegistry::default();
        reg.put(st("a").with_status(LoopStatus::Stopped));
        assert!(reg.get("a").is_some(), "get returns regardless of status");
        assert!(reg.get_active("a").is_none(), "get_active skips Stopped");
    }

    #[test]
    fn commit_field_update_refuses_stopped_or_missing_loop() {
        // Lost the race to a concurrent stop / cap-exhaustion → no-op false,
        // so the tool reports the update did not land instead of lying.
        let reg = LoopRegistry::default();
        reg.put(st("a").with_status(LoopStatus::Stopped));
        assert!(!reg.commit_field_update(st("a").with_max_iterations(Some(5)), false));
        assert!(
            !reg.commit_field_update(st("gone").with_max_iterations(Some(5)), false),
            "no loop for this session → false"
        );
    }

    #[test]
    fn commit_field_update_never_clobbers_owner_scope() {
        // A tool-side field update built from a bare snapshot must not roll
        // back the owner/scope recorded at creation.
        let reg = LoopRegistry::default();
        let attr = crate::scope::ScopeAttribution::personal("u-alice");
        reg.put(st("a").with_owner_scope(Some(&attr)));
        // The snapshot carries the live row's incarnation but NO owner scope
        // (the tool never re-stamps one) — the commit must not roll the
        // creation-time owner back.
        let next = reg
            .get("a")
            .unwrap()
            .with_owner_scope(None)
            .with_max_iterations(Some(9));
        assert!(reg.commit_field_update(next, false));
        let s = reg.get("a").unwrap();
        assert_eq!(s.max_iterations, Some(9), "cap change applied");
        assert_eq!(s.owner_user_id.as_deref(), Some("u-alice"));
        assert_eq!(s.scope_id.as_deref(), Some("personal:u-alice"));
    }

    #[test]
    fn commit_field_update_never_clobbers_the_telecom_origin() {
        // A tool-side field update is built from a snapshot that never carries
        // the creator's origin; it must neither drop it nor let the updating
        // run's (possibly different) context replace it.
        let ctx = crate::gateway::telecom::run_origin::sample_public_context("b-1");
        let reg = LoopRegistry::default();
        reg.put(st("a").with_telecom_origin(Some(ctx.clone())));
        // The snapshot carries the live incarnation but no origin — the
        // creator's origin is creation-owned.
        let next = reg
            .get("a")
            .unwrap()
            .with_telecom_origin(None)
            .with_max_iterations(Some(9));
        assert!(reg.commit_field_update(next, true));
        assert_eq!(reg.get("a").unwrap().telecom_origin, Some(ctx.clone()));

        // And an ordinary loop is not promoted by an update built from a
        // snapshot that claims one.
        reg.put(st("b"));
        let forged = reg
            .get("b")
            .unwrap()
            .with_max_iterations(Some(3))
            .with_telecom_origin(Some(ctx));
        assert!(reg.commit_field_update(forged, false));
        assert_eq!(reg.get("b").unwrap().telecom_origin, None);
    }

    #[test]
    fn pause_then_resume_keeps_the_telecom_origin() {
        let ctx = crate::gateway::telecom::run_origin::sample_public_context("b-1");
        let reg = LoopRegistry::default();
        reg.put(st("a").with_telecom_origin(Some(ctx.clone())));
        reg.transition("a", LoopStatus::Paused, Some("user".into()));
        reg.transition("a", LoopStatus::Active, None);
        assert_eq!(reg.get("a").unwrap().telecom_origin, Some(ctx));
    }

    #[test]
    fn a_restarted_loop_under_none_replaces_the_old_origin() {
        let ctx = crate::gateway::telecom::run_origin::sample_public_context("b-1");
        let reg = LoopRegistry::default();
        reg.put(st("a").with_telecom_origin(Some(ctx)));
        reg.put(st("a")); // `put` overwrites the whole session entry
        assert_eq!(reg.get("a").unwrap().telecom_origin, None);
    }

    #[test]
    fn pause_all_owned_by_pauses_exactly_that_users_loops() {
        let reg = LoopRegistry::default();
        let alice = crate::scope::ScopeAttribution::personal("u-alice");
        let bob = crate::scope::ScopeAttribution::personal("u-bob");
        reg.put(st("s-alice-1").with_owner_scope(Some(&alice)));
        reg.put(st("s-alice-2").with_owner_scope(Some(&alice)));
        reg.put(st("s-bob").with_owner_scope(Some(&bob)));
        // A legacy (pre-P1) loop: owner_user_id is None, never alice's.
        reg.put(st("s-legacy"));

        let count = reg.pause_all_owned_by("u-alice");
        assert_eq!(count, 2, "only alice's two loops are paused");

        assert_eq!(reg.get("s-alice-1").unwrap().status, LoopStatus::Paused);
        assert_eq!(reg.get("s-alice-2").unwrap().status, LoopStatus::Paused);
        assert_eq!(
            reg.get("s-bob").unwrap().status,
            LoopStatus::Active,
            "bob's loop must be untouched"
        );
        assert_eq!(
            reg.get("s-legacy").unwrap().status,
            LoopStatus::Active,
            "legacy None-owner rows belong to the platform owner, not alice — untouched"
        );
    }

    /// The deliberate asymmetry, pinned with two explicit numbers rather than
    /// with an equality: a loop alice owns but has already stopped is
    /// 0-changed to the freeze and still hers in the dossier.
    #[test]
    fn count_owned_by_counts_what_she_owns_not_what_a_freeze_would_change() {
        let reg = LoopRegistry::default();
        let alice = crate::scope::ScopeAttribution::personal("u-alice");
        let bob = crate::scope::ScopeAttribution::personal("u-bob");
        reg.put(st("s-alice-active").with_owner_scope(Some(&alice)));
        reg.put(
            st("s-alice-stopped")
                .with_owner_scope(Some(&alice))
                .with_status(LoopStatus::Stopped),
        );
        reg.put(st("s-bob").with_owner_scope(Some(&bob)));
        reg.put(st("s-legacy"));

        assert_eq!(
            reg.count_owned_by("u-alice"),
            2,
            "the read counts what she OWNS, the stopped loop included"
        );
        assert_eq!(
            reg.pause_all_owned_by("u-alice"),
            1,
            "the freeze reports only what it CHANGED — the stopped loop is 0-changed"
        );
        assert_eq!(
            reg.count_owned_by("u-nobody"),
            0,
            "an unstamped loop appears in no principal's dossier"
        );
    }

    #[test]
    fn pause_all_owned_by_is_a_no_op_for_a_user_with_no_loops() {
        let reg = LoopRegistry::default();
        let bob = crate::scope::ScopeAttribution::personal("u-bob");
        reg.put(st("s-bob").with_owner_scope(Some(&bob)));
        assert_eq!(reg.pause_all_owned_by("u-alice"), 0);
        assert_eq!(reg.get("s-bob").unwrap().status, LoopStatus::Active);
    }

    #[test]
    fn transition_enforces_the_legality_matrix() {
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        // Active → Paused → Active → Stopped is the legal round trip.
        assert_eq!(
            reg.transition("a", LoopStatus::Paused, Some("user".into())),
            TransitionOutcome::Applied {
                from: LoopStatus::Active
            }
        );
        assert_eq!(reg.get("a").unwrap().stop_reason.as_deref(), Some("user"));
        assert_eq!(
            reg.transition("a", LoopStatus::Active, None),
            TransitionOutcome::Applied {
                from: LoopStatus::Paused
            }
        );
        assert!(
            reg.get("a").unwrap().stop_reason.is_none(),
            "resuming clears the why-it-is-not-ticking note"
        );
        assert!(matches!(
            reg.transition("a", LoopStatus::Stopped, Some("done".into())),
            TransitionOutcome::Applied { .. }
        ));
        // Stopped is terminal: neither resume nor pause may resurrect it, and a
        // second stop is a reportable no-op rather than a silent success.
        for to in [LoopStatus::Active, LoopStatus::Paused, LoopStatus::Stopped] {
            assert_eq!(
                reg.transition("a", to, None),
                TransitionOutcome::Refused {
                    current: LoopStatus::Stopped
                },
                "{to:?} out of Stopped must be refused"
            );
        }
        assert_eq!(
            reg.get("a").unwrap().stop_reason.as_deref(),
            Some("done"),
            "a refused move must not overwrite the real stop reason"
        );
        assert_eq!(
            reg.transition("gone", LoopStatus::Stopped, None),
            TransitionOutcome::Missing
        );
    }

    #[test]
    fn stop_all_quiets_every_session_and_reports_only_real_stops() {
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        reg.put(st("b").with_status(LoopStatus::Paused));
        reg.put(
            st("c")
                .with_status(LoopStatus::Stopped)
                .with_stop_reason(Some("earlier cap".into())),
        );
        let mut stopped = reg.stop_all("Stopped by kill switch.");
        stopped.sort();
        assert_eq!(
            stopped,
            vec!["a".to_string(), "b".to_string()],
            "already-stopped loops are not re-reported"
        );
        for s in ["a", "b"] {
            let l = reg.get(s).unwrap();
            assert!(!l.is_active() && !l.is_paused());
            assert_eq!(l.stop_reason.as_deref(), Some("Stopped by kill switch."));
        }
        assert_eq!(
            reg.get("c").unwrap().stop_reason.as_deref(),
            Some("earlier cap"),
            "an untouched loop keeps its original reason"
        );
        assert!(LoopRegistry::default().stop_all("x").is_empty());
    }

    #[test]
    fn commit_field_update_keeps_the_live_lifecycle_state() {
        // A paused loop is updatable (that is what pause is for), but the tool's
        // snapshot may have been taken while it was still Active. Committing the
        // snapshot's status would silently un-pause it.
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        let stale_active_snapshot = reg.get("a").unwrap().with_max_iterations(Some(7));
        assert!(matches!(
            reg.transition("a", LoopStatus::Paused, Some("held".into())),
            TransitionOutcome::Applied { .. }
        ));
        assert!(
            reg.commit_field_update(stale_active_snapshot, false),
            "a paused loop accepts field updates"
        );
        let live = reg.get("a").unwrap();
        assert_eq!(live.max_iterations, Some(7), "the cap change landed");
        assert!(live.is_paused(), "the live pause survived a stale snapshot");
        assert_eq!(live.stop_reason.as_deref(), Some("held"));
    }

    /// The variant is the operator-facing severity of this handle going
    /// missing (`FailsOpen` => Error and a non-zero `aleph doctor`;
    /// `IndistinguishableDefault` / `ConsumerDecides` => Warning;
    /// `FailsClosed` => Info), and it is DERIVED from the consumers named on
    /// the static above. Pinned in the module that owns the handle, because
    /// that is the only place a reclassification and a re-read of those
    /// consumers can be made to happen together — the aggregate figure in
    /// FEATURE_LOCATOR cannot tell a reclassification from a new slot.
    /// `census::every_slot_pins_its_own_missing_semantics` requires this by
    /// slot id.
    #[test]
    fn the_registry_slot_pins_its_missing_semantics() {
        assert_eq!(global_slot().id(), "looping/registry");
        assert!(
            matches!(global_slot().missing(), MissingSemantics::ConsumerDecides),
            "`looping/registry` is classified ConsumerDecides from its consumers; changing that \
             means re-reading them, not re-typing this line"
        );
    }
}
