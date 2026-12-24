//! Run-lifetime concurrency limiter.
//!
//! Unlike the RPC lane permit (`lane.rs`, released at dispatch — audit 1.4),
//! a `RunPermit` is held for the whole run (acquired at the gate, dropped when
//! `execute()` returns). Every run needs both a global slot and an agent
//! slot. By default, independent task checkouts have separate agent slots.
//! An operator-supplied cap always spans the entire agent (audit C4).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use arc_swap::ArcSwap;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::sync_primitives::Mutex;

/// Snapshot of the limiter's slot usage, surfaced via
/// `gateway.metrics.run_concurrency` (Task 8, audit 3.4) — "N/M run slots in
/// use" for ops dashboards / Panel UIs. `pub` (not module-local): reached
/// through the public `ExecutionAdapter` trait and `ExecutionEngine` (both
/// externally-reachable types), so the return type must be at least as
/// visible — mirrors `LaneOccupancy` (`lane.rs`), the sibling diagnostics
/// snapshot for `gateway.metrics.lanes`.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ConcurrencySnapshot {
    pub global_in_use: usize,
    pub global_total: usize,
    /// Agent-wide sub-cap, or zero when only individual groups have a cap.
    pub per_agent_cap: usize,
    /// Default limit shared by ordinary chats or by sessions of one checkout.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub per_group_cap: Option<usize>,
    /// Runs currently blocked in `acquire().await` because both caps were full
    /// when they were admitted — the queue depth behind the semaphores. `0` in
    /// the common unsaturated case; a rising value is the early-warning signal
    /// that surfaced the previously-untyped `RunQueued` TODO (audit 1.2 keeps
    /// the run queued rather than rejected).
    pub waiting: usize,
    /// Per-agent in-use slot counts, only for agents holding ≥1 run, sorted by
    /// usage desc then agent id. Lets the dashboard see *which* isolation
    /// boundary is saturating, not just the global total.
    pub per_agent: Vec<AgentSlotUsage>,
}

/// One agent's live run-slot usage within the limiter (a row of
/// [`ConcurrencySnapshot::per_agent`]).
#[derive(Debug, Clone, serde::Serialize)]
pub struct AgentSlotUsage {
    pub agent_id: String,
    pub in_use: usize,
}

pub(super) struct RunPermit {
    _global: OwnedSemaphorePermit,
    _agent: OwnedSemaphorePermit,
}

/// Increments `waiting` on construction and decrements on drop, so a run
/// blocked in [`ConcurrencyLimiter::acquire`] is counted for exactly its wait
/// duration — and a caller future dropped mid-await can't leak a phantom
/// waiter (Drop runs on unwind too).
struct WaitGuard<'a>(&'a AtomicUsize);

impl<'a> WaitGuard<'a> {
    fn enter(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter)
    }
}

impl Drop for WaitGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct AgentLimits {
    explicit: Option<usize>,
    slots: HashMap<(String, Option<PathBuf>), Arc<Semaphore>>,
}

impl AgentLimits {
    fn cap(&self) -> usize {
        self.explicit.unwrap_or(3).max(1)
    }
}

pub(super) struct ConcurrencyLimiter {
    /// Hot-swappable so `reconfigure` can resize (tokio 1.35 `Semaphore` grows
    /// via `add_permits` but cannot shrink; a whole-semaphore swap is the
    /// version-safe resize). In-flight permits held against the previous
    /// `Arc<Semaphore>` keep it alive until they drop, so a shrink overshoots
    /// transiently by at most the old in-flight count, then converges.
    global: ArcSwap<Semaphore>,
    global_total: AtomicUsize,
    per_agent: Mutex<AgentLimits>,
    /// Live count of runs blocked in `acquire().await` (queue depth).
    waiting: AtomicUsize,
}

impl ConcurrencyLimiter {
    #[must_use]
    pub(super) fn new(global_cap: usize, per_agent_cap: Option<usize>) -> Self {
        // Clamp to >=1 (a 0-permit semaphore would deadlock every run).
        let global_cap = global_cap.max(1);
        Self {
            global: ArcSwap::from_pointee(Semaphore::new(global_cap)),
            global_total: AtomicUsize::new(global_cap),
            per_agent: Mutex::new(AgentLimits {
                explicit: per_agent_cap,
                slots: HashMap::new(),
            }),
            waiting: AtomicUsize::new(0),
        }
    }

    /// Live-resize both caps (hot-reload of `[execution] max_runs_*`). The
    /// global semaphore is swapped wholesale; the per-agent map is cleared so
    /// each agent's sub-semaphore rebuilds lazily at the new cap. In-flight
    /// permits against the old semaphores stay valid until dropped.
    pub(super) fn reconfigure(&self, global_cap: usize, per_agent_cap: Option<usize>) {
        let global_cap = global_cap.max(1);
        self.global.store(Arc::new(Semaphore::new(global_cap)));
        self.global_total.store(global_cap, Ordering::Release);
        let mut limits = self.per_agent.lock().unwrap_or_else(|e| e.into_inner());
        limits.explicit = per_agent_cap;
        limits.slots.clear();
    }

    fn agent_sem(&self, agent_id: &str, checkout: Option<&Path>) -> Arc<Semaphore> {
        // Read the policy and select its semaphore under the same lock as reload.
        let mut limits = self.per_agent.lock().unwrap_or_else(|e| e.into_inner());
        let cap = limits.cap();
        let task = checkout
            .filter(|_| limits.explicit.is_none())
            .map(Path::to_owned);
        // Don't retain a path for every task ever opened. Waiters and permits
        // own a strong reference until they are cancelled or released.
        limits
            .slots
            .retain(|(_, path), sem| path.is_none() || Arc::strong_count(sem) > 1);
        limits
            .slots
            .entry((agent_id.to_owned(), task))
            .or_insert_with(|| Arc::new(Semaphore::new(cap)))
            .clone()
    }

    /// Acquire both a global and a per-agent permit, awaiting if either cap is
    /// full. The per-agent permit is taken first so a saturated agent waits on
    /// its own sub-cap without consuming a scarce global slot. Time spent
    /// blocked here is reflected in `snapshot().waiting`.
    ///
    /// # Order trade-off (reviewed; intentional)
    ///
    /// Agent-first means a run parked on the GLOBAL semaphore holds its agent
    /// permit while it waits. The audit flagged the corner: with
    /// `max_runs_per_agent=3, max_runs_global=1`, three runs of agent A each
    /// hold an agent slot and queue on the single global slot, so a fourth
    /// agent-A run is rejected (agent cap reads full) even though only one is
    /// executing. That is real, and it is the price of the invariant this
    /// order protects: a saturated agent must NEVER hold a global slot while
    /// merely *waiting* for admission. The reverse order (global-first) would
    /// let a flood of one agent's runs occupy every global slot in the wait
    /// queue and starve every OTHER agent out of the global semaphore — the
    /// cross-tenant failure mode this limiter exists to prevent. Agent-first
    /// contains the blast radius to the offending agent (its own extra runs
    /// fail fast); global-first spreads it to all tenants. Given the defaults
    /// (`global=8, per_agent=3`) the flagged corner needs an aggressively
    /// mis-sized config to matter, and the fix direction would reopen the
    /// worse failure. Keeping agent-first; this note is the record of the
    /// decision.
    pub(super) async fn acquire_for(&self, agent_id: &str, checkout: Option<&Path>) -> RunPermit {
        let _wait = WaitGuard::enter(&self.waiting);
        let agent_sem = self.agent_sem(agent_id, checkout);
        let agent = agent_sem
            .acquire_owned()
            .await
            .expect("agent sem never closed");
        // Clone the current global semaphore Arc, then await on it — never hold
        // the ArcSwap guard across the await (a concurrent reconfigure must not
        // be blocked, and the permit binds to whichever semaphore was live).
        let global_sem = self.global.load_full();
        let global = global_sem
            .acquire_owned()
            .await
            .expect("global sem never closed");
        RunPermit {
            _global: global,
            _agent: agent,
        }
    }

    /// Non-blocking variant. Returns `None` if either cap is currently full.
    #[must_use]
    pub(super) fn try_acquire_for(
        &self,
        agent_id: &str,
        checkout: Option<&Path>,
    ) -> Option<RunPermit> {
        let agent_sem = self.agent_sem(agent_id, checkout);
        let agent = Arc::clone(&agent_sem).try_acquire_owned().ok()?;
        let global_sem = self.global.load_full();
        let global = global_sem.try_acquire_owned().ok()?;
        Some(RunPermit {
            _global: global,
            _agent: agent,
        })
    }

    #[cfg(test)]
    pub(super) async fn acquire(&self, agent_id: &str) -> RunPermit {
        self.acquire_for(agent_id, None).await
    }

    #[cfg(test)]
    pub(super) fn try_acquire(&self, agent_id: &str) -> Option<RunPermit> {
        self.try_acquire_for(agent_id, None)
    }

    #[must_use]
    pub(super) fn snapshot(&self) -> ConcurrencySnapshot {
        let global_sem = self.global.load_full();
        let global_total = self.global_total.load(Ordering::Acquire);
        let (per_agent_cap, per_group_cap, per_agent) = {
            let limits = self.per_agent.lock().unwrap_or_else(|e| e.into_inner());
            let cap = limits.cap();
            let mut usage = HashMap::new();
            for ((id, _), sem) in &limits.slots {
                let used = cap.saturating_sub(sem.available_permits());
                if used > 0 {
                    *usage.entry(id.clone()).or_insert(0) += used;
                }
            }
            let mut rows: Vec<_> = usage
                .into_iter()
                .map(|(agent_id, in_use)| AgentSlotUsage { agent_id, in_use })
                .collect();
            rows.sort_by(|a, b| {
                b.in_use
                    .cmp(&a.in_use)
                    .then_with(|| a.agent_id.cmp(&b.agent_id))
            });
            // The rows aggregate every checkout. A group cap cannot be used
            // as their denominator, even when only one group is busy.
            match limits.explicit {
                Some(_) => (cap, None, rows),
                None => (0, Some(cap), rows),
            }
        };
        ConcurrencySnapshot {
            global_in_use: global_total.saturating_sub(global_sem.available_permits()),
            global_total,
            per_agent_cap,
            per_group_cap,
            waiting: self.waiting.load(Ordering::Acquire),
            per_agent,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_session_scope_metrics_do_not_report_group_cap_for_agent_total() {
        let limiter = ConcurrencyLimiter::new(8, None);
        let permits: Vec<_> = ["one", "two", "three", "four", "five"]
            .into_iter()
            .map(|task| {
                limiter
                    .try_acquire_for("main", Some(Path::new(task)))
                    .unwrap()
            })
            .collect();
        let snapshot = limiter.snapshot();
        assert_eq!(snapshot.per_agent.len(), 1);
        assert_eq!(snapshot.per_agent[0].in_use, 5);
        assert_eq!(snapshot.per_agent_cap, 0);
        assert_eq!(snapshot.per_group_cap, Some(3));
        drop(permits);
        limiter.reconfigure(8, Some(3));
        let _permit = limiter
            .try_acquire_for("main", Some(Path::new("one")))
            .unwrap();
        assert_eq!(limiter.snapshot().per_agent_cap, 3);
        assert_eq!(limiter.snapshot().per_group_cap, None);
    }

    #[test]
    fn worktree_session_scope_limits_by_checkout_unless_explicit() {
        let limiter = ConcurrencyLimiter::new(8, None);
        let mut held = Vec::new();
        for _ in 0..3 {
            held.push(limiter.try_acquire("main").unwrap());
        }
        assert!(limiter.try_acquire("main").is_none());
        for task in ["one", "two", "three", "four", "five"] {
            held.push(
                limiter
                    .try_acquire_for("main", Some(Path::new(task)))
                    .unwrap(),
            );
        }
        assert_eq!(limiter.snapshot().per_agent[0].in_use, 8);
        assert!(limiter
            .try_acquire_for("main", Some(Path::new("six")))
            .is_none());
        drop(held);
        let same_task = Some(Path::new("same"));
        let held: Vec<_> = (0..3)
            .map(|_| limiter.try_acquire_for("main", same_task).unwrap())
            .collect();
        assert!(limiter.try_acquire_for("main", same_task).is_none());
        assert!(limiter.try_acquire("main").is_some());
        drop(held);
        limiter.reconfigure(8, Some(3));
        let held: Vec<_> = ["one", "two", "three"]
            .into_iter()
            .map(|task| {
                limiter
                    .try_acquire_for("main", Some(Path::new(task)))
                    .unwrap()
            })
            .collect();
        assert!(limiter.try_acquire("main").is_none());
        assert!(limiter
            .try_acquire_for("main", Some(Path::new("four")))
            .is_none());
        drop(held);
        limiter.reconfigure(8, Some(1));
        let _chat = limiter.try_acquire("main").unwrap();
        assert!(limiter.try_acquire_for("main", same_task).is_none());
    }

    #[tokio::test]
    async fn global_cap_bounds_total_and_releases_on_drop() {
        let lim = ConcurrencyLimiter::new(2, Some(5));
        let p1 = lim.try_acquire("main").expect("slot 1");
        let p2 = lim.try_acquire("other").expect("slot 2");
        assert!(lim.try_acquire("third").is_none(), "global cap=2 已满");
        assert_eq!(lim.snapshot().global_in_use, 2);
        drop(p1);
        assert!(lim.try_acquire("third").is_some(), "drop 释放全局槽");
        drop(p2);
    }

    #[tokio::test]
    async fn per_agent_cap_bounds_one_agent_without_starving_others() {
        let lim = ConcurrencyLimiter::new(10, Some(2));
        let _a1 = lim.try_acquire("main").unwrap();
        let _a2 = lim.try_acquire("main").unwrap();
        assert!(lim.try_acquire("main").is_none(), "per-agent cap=2 已满");
        assert!(
            lim.try_acquire("other").is_some(),
            "别的 agent 不受 main 影响"
        );
    }

    #[tokio::test]
    async fn snapshot_reports_per_agent_usage_sorted_and_idle_omitted() {
        let lim = ConcurrencyLimiter::new(10, Some(3));
        let _m1 = lim.try_acquire("main").unwrap();
        let _m2 = lim.try_acquire("main").unwrap();
        let _o1 = lim.try_acquire("other").unwrap();
        // Touch a third agent then release, so its semaphore is resident but idle.
        drop(lim.try_acquire("idle").unwrap());

        let snap = lim.snapshot();
        assert_eq!(snap.per_agent_cap, 3);
        assert_eq!(snap.global_in_use, 3);
        // Idle agent omitted; busiest first, ties broken by id.
        assert_eq!(snap.per_agent.len(), 2, "只列有活跃 run 的 agent");
        assert_eq!(snap.per_agent[0].agent_id, "main");
        assert_eq!(snap.per_agent[0].in_use, 2);
        assert_eq!(snap.per_agent[1].agent_id, "other");
        assert_eq!(snap.per_agent[1].in_use, 1);
    }

    #[tokio::test]
    async fn reconfigure_grows_and_shrinks_caps() {
        let lim = ConcurrencyLimiter::new(1, Some(1));
        let _p1 = lim.try_acquire("main").expect("slot 1");
        assert!(lim.try_acquire("other").is_none(), "global cap=1 已满");

        // Grow global to 3 → a new agent can now acquire.
        lim.reconfigure(3, Some(2));
        assert_eq!(lim.snapshot().global_total, 3);
        assert_eq!(lim.snapshot().per_agent_cap, 2);
        let _p2 = lim.try_acquire("other").expect("grown global slot");
        // Old in-flight permit still valid (held against the pre-swap semaphore).
        drop(_p1);

        // Shrink global to 1: new acquires bounded by the new semaphore.
        lim.reconfigure(1, Some(1));
        assert_eq!(lim.snapshot().global_total, 1);
    }

    #[tokio::test]
    async fn reconfigure_rebuilds_per_agent_caps() {
        let lim = ConcurrencyLimiter::new(10, Some(1));
        let _a1 = lim.try_acquire("main").unwrap();
        assert!(lim.try_acquire("main").is_none(), "per-agent cap=1 已满");
        // Raise per-agent cap → the same agent gets a fresh semaphore at cap 3.
        lim.reconfigure(10, Some(3));
        let _a2 = lim.try_acquire("main").expect("re-capped agent slot");
        let _a3 = lim.try_acquire("main").expect("re-capped agent slot");
    }

    #[tokio::test]
    async fn waiting_counts_blocked_acquires_and_clears_on_acquire() {
        let lim = Arc::new(ConcurrencyLimiter::new(1, Some(5)));
        let held = lim.try_acquire("main").expect("slot 1");
        assert_eq!(lim.snapshot().waiting, 0);

        let lim2 = Arc::clone(&lim);
        let blocked = tokio::spawn(async move { lim2.acquire("other").await });

        // Poll until the spawned task parks on the full global semaphore.
        let mut saw_wait = false;
        for _ in 0..100 {
            if lim.snapshot().waiting == 1 {
                saw_wait = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(saw_wait, "blocked acquire must register as one waiter");

        drop(held);
        let _permit = blocked
            .await
            .expect("blocked acquire completes after release");
        assert_eq!(lim.snapshot().waiting, 0, "waiter cleared once it acquires");
    }
}
