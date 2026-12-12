//! Per-session run mutual-exclusion registry.
//!
//! Replaces the per-agent `AgentState` gate (`agent_instance.rs::try_start_run`).
//! Exactly one run may be Running per `SessionKey` at a time (INV-SEQ / audit
//! 4.2: prevents two runs interleaving one session's `session_events`, which
//! would corrupt the transcript). Sessions of the *same* agent no longer
//! contend — they run in parallel (bounded by `ConcurrencyLimiter`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use aleph_protocol::metrics::{RunPhase, RunRegistration};

use super::ExecutionError;
use crate::gateway::event_bus::GatewayEventBus;
use crate::gateway::events::GatewayEventFrame;
use crate::gateway::execution_adapter::{ChatRunCancellation, SessionBusy};
use crate::routing::session_key::SessionKey;
use crate::sync_primitives::Mutex;

/// Tracks the single in-flight run per session. `session_key_string -> run_id`.
#[derive(Default)]
pub(super) struct SessionRunRegistry {
    running: Mutex<HashMap<String, RunClaim>>,
    admission: crate::sync_primitives::KeyedAsyncLocks,
    /// Monotonic version stamped under the `running` lock on every effective
    /// claim, phase transition and release, so snapshots are internally consistent and
    /// consumers can drop reordered/stale broadcasts.
    seq: AtomicU64,
    /// Optional broadcast sink (injected post-construction, mirrors the
    /// engine's own `event_bus: Option`). When present, every state change
    /// publishes `RunningSetChanged` so the Panel red-dot stays authoritative.
    event_bus: OnceLock<Arc<GatewayEventBus>>,
}

struct RunClaim {
    registration: RunRegistration,
    queued_draft_issuer: Option<String>,
}

impl SessionRunRegistry {
    /// Inject the broadcast sink once (idempotent no-op if already set). Called
    /// by the engine when its own `event_bus` is wired.
    pub(super) fn set_event_bus(&self, bus: Arc<GatewayEventBus>) {
        let _ = self.event_bus.set(bus);
    }

    /// Internally consistent `(seq, running_keys)` read under the map lock.
    /// Broadcasts use the snapshot already captured at each seq bump.
    #[must_use]
    pub(super) fn running_snapshot(&self) -> (u64, Vec<String>) {
        let map = self.running.lock().unwrap_or_else(|e| e.into_inner());
        let seq = self.seq.load(Ordering::Acquire);
        (seq, map.keys().cloned().collect())
    }

    pub(super) fn registration_snapshot(&self) -> (u64, HashMap<String, RunRegistration>) {
        let map = self.running.lock().unwrap_or_else(|e| e.into_inner());
        (self.seq.load(Ordering::Acquire), Self::registrations(&map))
    }

    fn registrations(map: &HashMap<String, RunClaim>) -> HashMap<String, RunRegistration> {
        map.iter()
            .map(|(key, claim)| (key.clone(), claim.registration.clone()))
            .collect()
    }

    // Capture under the mutation lock so a racing release cannot erase the
    // claim from its own frame. Serialize and publish only after unlocking.
    fn changed(&self, map: &HashMap<String, RunClaim>) -> Option<GatewayEventFrame> {
        let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.event_bus.get()?;
        Some(GatewayEventFrame::RunningSetChanged {
            seq,
            running: map.keys().cloned().collect(),
            registrations: Self::registrations(map),
        })
    }

    fn publish_snapshot(&self, frame: Option<GatewayEventFrame>) {
        if let (Some(bus), Some(frame)) = (self.event_bus.get(), frame) {
            let _ = bus.publish_frame(&frame);
        }
    }

    /// Admission can precede the first session row. Publish a fresh revision
    /// after `ensure_session` so fail-closed projections can now resolve it.
    pub(super) fn republish_running_set(&self) {
        let frame = {
            let map = self.running.lock().unwrap_or_else(|e| e.into_inner());
            self.changed(&map)
        };
        self.publish_snapshot(frame);
    }

    pub(super) async fn admit(
        &self,
        session_key: &SessionKey,
        run_id: &str,
        cancellation: Option<&ChatRunCancellation>,
    ) -> Result<bool, ExecutionError> {
        let session = session_key.to_key_string();
        let _permit = self.lock_admission(&session).await;
        if let Some(cancellation) = cancellation {
            cancellation.check()?;
        }
        if crate::gateway::busy_queue::panel_draft_cancelled(&session, run_id) {
            return Err(ExecutionError::Cancelled);
        }
        Ok(self.claim_slot(session_key, run_id))
    }

    pub(super) async fn lock_admission(
        &self,
        session_key: &str,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        self.admission.slot(session_key).lock_owned().await
    }

    pub(super) async fn lock_idle_session(
        &self,
        session_key: &str,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>, SessionBusy> {
        let permit = self.lock_admission(session_key).await;
        if self.run_id_for(session_key).is_some() {
            return Err(SessionBusy);
        }
        Ok(permit)
    }

    #[cfg(test)]
    #[must_use]
    pub(super) fn try_claim(&self, session_key: &SessionKey, run_id: &str) -> bool {
        self.claim_slot(session_key, run_id)
    }

    /// Atomically claim this session's single run slot. `true` = claimed,
    /// `false` = a run is already active on this session (caller routes the
    /// message to the per-session `BusyInputMode` steer/interrupt/queue path).
    fn claim_slot(&self, session_key: &SessionKey, run_id: &str) -> bool {
        let key = session_key.to_key_string();
        let frame = {
            let mut map = self.running.lock().unwrap_or_else(|e| e.into_inner());
            if map.contains_key(&key) {
                return false;
            }
            map.insert(
                key.clone(),
                RunClaim {
                    registration: RunRegistration {
                        run_id: run_id.to_owned(),
                        phase: RunPhase::Queued,
                    },
                    queued_draft_issuer: None,
                },
            );
            self.changed(&map)
        };
        // Withdraw the ticket even while waiting for capacity. Steer and
        // Interrupt must be able to reach the claimant through the busy lane.
        if let Some(issuer) = crate::gateway::busy_queue::mark_admitted(&key, run_id) {
            let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(claim) = running
                .get_mut(&key)
                .filter(|claim| claim.registration.run_id == run_id)
            {
                claim.queued_draft_issuer = Some(issuer);
            }
        }
        self.publish_snapshot(frame);
        true
    }

    /// Only the claimant that passed the concurrency and admission gates may transition.
    pub(super) fn mark_running(&self, key: &SessionKey, run_id: &str) -> bool {
        let key = key.to_key_string();
        let frame = {
            let mut map = self.running.lock().unwrap_or_else(|e| e.into_inner());
            let Some(claim) = map.get_mut(&key) else {
                return false;
            };
            if claim.registration.run_id != run_id || claim.registration.phase != RunPhase::Queued {
                return false;
            }
            claim.registration.phase = RunPhase::Running;
            self.changed(&map)
        };
        self.publish_snapshot(frame);
        true
    }

    /// Release this session's run slot. Idempotent, and only releases when the
    /// stored `run_id` matches — a superseded run's late release can't free a
    /// newer run's claim.
    ///
    /// **Audit fix**: snapshot is captured under the same lock as the seq bump
    /// so a racing `try_claim` cannot erase the release's broadcast.
    pub(super) fn release(&self, session_key: &SessionKey, run_id: &str) {
        let key = session_key.to_key_string();
        let frame = {
            let mut map = self.running.lock().unwrap_or_else(|e| e.into_inner());
            if map
                .get(&key)
                .map(|claim| claim.registration.run_id.as_str())
                != Some(run_id)
            {
                return;
            }
            map.remove(&key);
            self.changed(&map)
        };
        crate::gateway::busy_queue::notify_slot_free(&key);
        self.publish_snapshot(frame);
    }

    /// The run id currently claiming `session_key`, if any.
    ///
    /// Point lookup twin of [`Self::running_keys`]: that one answers "which
    /// sessions are busy" (the sidebar dot), this one answers "and which run
    /// is it" for ONE session the caller has already been cleared to address.
    /// Reading the claim map is what makes it authoritative for runs started
    /// by any interface — the Panel's own `AgentRunManager::active_runs` only
    /// ever holds runs the Panel itself started.
    #[must_use]
    pub(super) fn run_id_for(&self, session_key: &str) -> Option<String> {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_key)
            .map(|claim| claim.registration.run_id.clone())
    }

    pub(super) fn owns_admitted_draft(
        &self,
        session_key: &str,
        run_id: &str,
        issuer: &str,
    ) -> bool {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_key)
            .is_some_and(|claim| {
                claim.registration.run_id == run_id
                    && claim.queued_draft_issuer.as_deref() == Some(issuer)
            })
    }

    /// Snapshot of every session with a run currently claimed — the live,
    /// authoritative "which sessions are running" set (the in-memory gate, not
    /// the cosmetic persisted store marker, which can go stale on crash).
    ///
    /// Surfaced beside the `ConcurrencyLimiter` snapshot via
    /// `gateway.metrics.run_concurrency` so a Panel can paint per-session
    /// running indicators on a fresh load, and for runs started by another
    /// interface (daemon / Telegram / another Panel) — cases client-side
    /// run-event refcounting alone can't see.
    ///
    /// This returns the WHOLE process's set. That handler narrows it to the
    /// calling user before it leaves the process, the same way `broadcast_change`'s
    /// frame is narrowed per socket (`event_visibility::EventVisibilityIndex::
    /// project_for`) — the two are one decision, because they seed and then
    /// maintain the same red dot.
    #[must_use]
    pub(super) fn running_keys(&self) -> Vec<String> {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a `(agent, conversation)` session key. `SessionKey::peer` is the
    /// real constructor for a per-peer DM session, keyed by `peer_id` — two
    /// different `conv` values under the SAME `agent` produce two distinct
    /// `SessionKey`s (distinct `to_key_string()`) while `agent_id()` stays
    /// identical, which is exactly the "same agent, different session" shape
    /// this registry must not contend on.
    fn sk(agent: &str, conv: &str) -> SessionKey {
        SessionKey::peer(agent, conv)
    }

    #[tokio::test]
    async fn idle_write_and_run_admission_serialize_only_the_same_session() {
        let registry = SessionRunRegistry::default();
        let session = sk("main", "edited");
        let sibling = sk("main", "other");
        let key = session.to_key_string();
        let write = registry.lock_idle_session(&key).await.unwrap();
        let admission = registry.admit(&session, "new-run", None);
        let mut admission = std::pin::pin!(admission);
        assert!(futures::poll!(&mut admission).is_pending());
        assert!(registry.admit(&sibling, "other-run", None).await.unwrap());
        drop(write);
        assert!(admission.await.unwrap());
        assert!(registry.lock_idle_session(&key).await.is_err());
        registry.release(&session, "new-run");
        assert!(registry.lock_idle_session(&key).await.is_ok());
    }

    #[test]
    fn claim_is_exclusive_per_session_but_free_across_sessions() {
        let reg = SessionRunRegistry::default();
        let a1 = sk("main", "conv-1");
        let a2 = sk("main", "conv-2"); // same agent, different session

        // Guard against a fake test: a1/a2 must be genuinely distinct sessions
        // of the genuinely same agent, not accidentally the same key twice.
        assert_eq!(a1.agent_id(), a2.agent_id(), "must be the same agent");
        assert_ne!(a1, a2, "must be two distinct sessions");

        assert!(reg.try_claim(&a1, "run-1"));
        assert!(
            !reg.try_claim(&a1, "run-1b"),
            "second claim on the same session must be rejected"
        );
        assert!(
            reg.try_claim(&a2, "run-2"),
            "same agent, different session must be admitted (true parallelism)"
        );

        reg.release(&a1, "run-1");
        assert!(
            reg.try_claim(&a1, "run-3"),
            "claim must succeed again after release"
        );
    }

    #[test]
    fn release_only_matching_run_id() {
        let reg = SessionRunRegistry::default();
        let s = sk("main", "conv-1");
        let key = s.to_key_string();
        assert!(reg.try_claim(&s, "run-A"));
        reg.release(&s, "run-STALE"); // late release from a stale run must not free the current claim
        assert!(
            reg.running_keys().contains(&key),
            "mismatched release must not take effect"
        );
        reg.release(&s, "run-A");
        assert!(!reg.running_keys().contains(&key));
    }

    #[test]
    fn running_keys_lists_every_claimed_session() {
        let reg = SessionRunRegistry::default();
        let a = sk("main", "conv-1");
        let b = sk("other", "conv-2");
        assert!(reg.running_keys().is_empty());
        assert!(reg.try_claim(&a, "run-a"));
        assert!(reg.try_claim(&b, "run-b"));
        let mut keys = reg.running_keys();
        keys.sort();
        let mut want = vec![a.to_key_string(), b.to_key_string()];
        want.sort();
        assert_eq!(keys, want);
    }

    /// The wire that makes mid-loop steering reachable at all: claiming the
    /// session's slot for a queued run withdraws that run's ticket from the
    /// busy wait lane, so the next message becomes the lane's front and can
    /// attempt delivery *while* the first run is still in flight (where the
    /// engine steers or interrupts it). Without this the follower parked behind
    /// a ticket held for the whole run and never reached `admit_run`.
    #[test]
    fn claim_withdraws_the_queued_run_from_its_wait_lane() {
        use crate::gateway::busy_queue;

        let reg = SessionRunRegistry::default();
        let s = sk("lane-agent", "conv-claim");
        let key = s.to_key_string();

        let running = busy_queue::register(&key, 8, "run-1").expect("lane accepts the message");
        let follower = busy_queue::register(&key, 8, "run-2").expect("lane accepts the follow-up");
        assert!(!follower.is_front(), "the follower starts behind");

        assert!(reg.try_claim(&s, "run-1"));
        assert!(
            follower.is_front(),
            "admitting run-1 must let the follow-up reach the engine mid-run"
        );
        assert_eq!(
            busy_queue::purge(&key),
            1,
            "only the still-waiting message is purgeable; the admitted run is not queued"
        );

        drop(running);
        drop(follower);
    }

    /// The point lookup a client joining a session mid-turn depends on. It has
    /// to answer for **any** interface's run, which is why it reads this
    /// registry (the single admission gate) and not `AgentRunManager::
    /// active_runs` (Panel-started runs only) — and it must not answer for a
    /// session that merely happens to have had a run at some point.
    #[test]
    fn run_id_for_names_the_claiming_run_and_nothing_else() {
        let reg = SessionRunRegistry::default();
        let busy = sk("main", "conv-busy");
        let idle = sk("main", "conv-idle");

        assert_eq!(reg.run_id_for(&busy.to_key_string()), None, "nothing yet");
        assert!(reg.try_claim(&busy, "run-live"));
        assert_eq!(
            reg.run_id_for(&busy.to_key_string()),
            Some("run-live".to_string())
        );
        assert_eq!(
            reg.run_id_for(&idle.to_key_string()),
            None,
            "a different session must not inherit the answer"
        );
        assert_eq!(
            reg.run_id_for("agent:main:peer:never-seen"),
            None,
            "and neither must an unknown key"
        );

        reg.release(&busy, "run-live");
        assert_eq!(
            reg.run_id_for(&busy.to_key_string()),
            None,
            "a finished turn is not one a client should try to join"
        );
    }

    #[tokio::test]
    async fn activity_permit_and_stale_release() {
        use super::super::concurrency::ConcurrencyLimiter;

        let registry = SessionRunRegistry::default();
        let bus = Arc::new(GatewayEventBus::new());
        let mut changes = bus.subscribe_typed();
        registry.set_event_bus(bus);
        let limiter = ConcurrencyLimiter::new(1, 1);
        let held = limiter.try_acquire("main").unwrap();
        let key = sk("main", "activity");
        let session = key.to_key_string();
        assert!(registry.admit(&key, "first", None).await.unwrap());
        assert!(limiter.try_acquire("main").is_none());
        let (seq, waiting) = registry.registration_snapshot();
        assert_eq!(waiting[&session].phase, RunPhase::Queued);
        registry.release(&key, "first");
        assert!(registry.registration_snapshot().1.is_empty());
        assert!(registry.admit(&key, "next", None).await.unwrap());
        assert!(!registry.mark_running(&key, "first"));
        let (_, next) = registry.registration_snapshot();
        drop(held);
        let _permit = limiter.acquire("main").await;
        assert!(registry.mark_running(&key, "next"));
        assert!(!registry.mark_running(&key, "next"));
        assert!(!registry.try_claim(&key, "follow-up"));
        registry.release(&key, "first");
        let (revision, admitted) = registry.registration_snapshot();
        assert_eq!(revision, seq + 3);
        assert_eq!(admitted[&session].phase, RunPhase::Running);
        assert_eq!(admitted[&session].run_id, "next");
        registry.release(&key, "next");
        assert!(registry.registration_snapshot().1.is_empty());

        for (index, expected) in [Some(waiting), None, Some(next), Some(admitted), None]
            .into_iter()
            .enumerate()
        {
            let GatewayEventFrame::RunningSetChanged {
                seq,
                running,
                registrations,
            } = changes.try_recv().unwrap()
            else {
                panic!("expected a running-set change");
            };
            assert_eq!(seq, index as u64 + 1);
            assert_eq!(registrations, expected.unwrap_or_default());
            assert_eq!(running, registrations.into_keys().collect::<Vec<_>>());
        }
        assert!(changes.is_empty());
    }

    #[test]
    fn seq_is_monotonic_across_claim_and_release() {
        let reg = SessionRunRegistry::default();
        let s = sk("main", "conv-1");
        let (seq0, keys0) = reg.running_snapshot();
        assert!(keys0.is_empty());
        assert!(reg.try_claim(&s, "run-1"));
        let (seq1, keys1) = reg.running_snapshot();
        assert!(seq1 > seq0, "claim bumps seq");
        assert_eq!(keys1, vec![s.to_key_string()]);
        reg.release(&s, "run-1");
        let (seq2, keys2) = reg.running_snapshot();
        assert!(seq2 > seq1, "release bumps seq");
        assert!(keys2.is_empty());
        // A no-op release (mismatched run id) must NOT bump seq.
        assert!(reg.try_claim(&s, "run-2"));
        let (seq3, _) = reg.running_snapshot();
        reg.release(&s, "STALE");
        let (seq4, _) = reg.running_snapshot();
        assert_eq!(seq3, seq4, "no-op release does not bump seq");
    }

    /// Regression: the running dot for the FIRST turn of a brand-new
    /// conversation.
    ///
    /// `try_claim` is the first statement of `ExecutionEngine::admit_run`,
    /// two `.await` points before `ensure_session` writes the session row, so
    /// the claim's frame is projected per connection
    /// (`event_visibility::EventVisibilityIndex::project_for`) against a key
    /// that resolves to nothing and is dropped — fail-closed and correct, but
    /// it means the socket receives `running: []`. Nothing re-fetched it: the
    /// next `RunningSetChanged` for a single in-flight run is the release at
    /// run end (which excludes the key too) and the Panel's cold-load seed
    /// only applies before any frame has arrived. The dot stayed dark for the
    /// whole turn — on a plain single-user loopback box too, where the caller
    /// resolves to `Some(OWNER_USER_ID)`.
    ///
    /// Both assertions are on the DELIVERED, PROJECTED payload — the bytes a
    /// Panel acts on — plus the seq, because `SessionMap::set_server_running`
    /// discards any frame whose seq is `<=` the one it already recorded: a
    /// re-publish that reused the claim's seq would be an inert fix.
    #[tokio::test]
    async fn a_new_sessions_key_reaches_its_owner_once_its_row_exists() {
        use crate::gateway::event_visibility::EventVisibilityIndex;
        use crate::gateway::session_store::file_backend::{
            FileSessionStore, FileSessionStoreConfig,
        };
        use crate::gateway::session_store::SessionStore;

        const RUNNING_SET_METHOD: &str = "stream.running_set_changed";

        fn delivered(rx: &mut tokio::sync::broadcast::Receiver<String>) -> serde_json::Value {
            let raw = rx.try_recv().expect("publish_frame delivers synchronously");
            let wire: serde_json::Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(
                wire["method"], RUNNING_SET_METHOD,
                "the registry's only frame is the running set"
            );
            wire
        }

        async fn projected_keys(
            index: &EventVisibilityIndex,
            wire: &serde_json::Value,
            store: &Arc<dyn SessionStore>,
        ) -> Vec<String> {
            let payload = index
                .project_for(
                    wire["method"].as_str().unwrap(),
                    wire.get("params"),
                    Some("u-newcomer"),
                    store,
                )
                .await
                .expect("the running set is always projected, never waved through");
            payload["running"]
                .as_array()
                .expect("a projected frame still carries a `running` array")
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        }

        let temp = tempfile::TempDir::new().unwrap();
        let store = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: temp.path().to_path_buf(),
            ..Default::default()
        })
        .unwrap();

        let bus = Arc::new(GatewayEventBus::new());
        let mut rx = bus.subscribe();
        let reg = SessionRunRegistry::default();
        reg.set_event_bus(Arc::clone(&bus));

        let session = sk("newcomer-agent", "conv-first-ever");
        let key = session.to_key_string();
        // ONE index across both frames on purpose: an absent row must not be
        // cached as a permanent denial, or the repair frame would be dropped too.
        let index = EventVisibilityIndex::new();

        // 1. Admission claims the slot while the row still does not exist.
        assert!(reg.try_claim(&session, "run-first"));
        let claim_frame = delivered(&mut rx);
        let store_dyn: Arc<dyn SessionStore> = Arc::new(store);
        assert!(
            projected_keys(&index, &claim_frame, &store_dyn)
                .await
                .is_empty(),
            "the premise: at claim time the key resolves to nobody and is dropped"
        );

        // 2. `execute.rs` creates the row (`agent.ensure_session`).
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("u-newcomer")),
            store_dyn.get_or_create(&session),
        )
        .await
        .unwrap();

        // 3. …and immediately re-publishes. THIS is the wire under test.
        reg.republish_running_set();
        let repair_frame = delivered(&mut rx);
        assert_eq!(
            projected_keys(&index, &repair_frame, &store_dyn).await,
            vec![key],
            "the owner must be told their brand-new session is running"
        );
        assert!(
            repair_frame["params"]["seq"].as_u64().unwrap()
                > claim_frame["params"]["seq"].as_u64().unwrap(),
            "a re-publish at the claim's seq is discarded by the client and fixes nothing"
        );
    }

    /// The production wire for the frame the test above proves is needed:
    /// `execute.rs` must re-publish AFTER `prepare_session_for_run`, not before. A
    /// source-level pin because the full `ExecutionEngine::execute` needs a
    /// live orchestrator to run a turn and so has no unit-level harness —
    /// without this, deleting the call leaves every test green.
    #[test]
    fn execute_republishes_the_running_set_after_creating_the_session_row() {
        let src = include_str!("execute.rs");
        // The needle is the scoped preparation helper, not `agent.ensure_session` directly:
        // creating the row without `run_loop::prepare_session_for_run`
        // leaves `owner_user_id`/`scope_id` NULL (the task-local does not cross
        // the producers' `tokio::spawn`), and an unstamped row is exactly what
        // the projection below cannot resolve. Both properties are about the
        // same statement, so they share one anchor.
        let ensure = src
            .find("run_loop::prepare_session_for_run(&agent, &request).await")
            .expect("execute.rs still creates the session row under the run's own scope");
        let republish = src
            .find("session_run_registry.republish_running_set()")
            .expect("execute.rs must re-publish the running set once the row exists");
        assert!(
            republish > ensure,
            "the re-publish must run AFTER the row exists, or it projects to nothing again"
        );
    }
}
