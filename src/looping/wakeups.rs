//! Durable transitions for the single in-flight wake of a session loop.

use std::cell::Cell;
use std::future::Future;
use std::sync::OnceLock;

use aleph_protocol::loop_wakeups::LoopKey;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{schedule::next_after, Cadence, LoopRegistry, LoopState, LoopStatus};
use crate::error::Result;
use crate::gateway::execution_engine::ExecutionError;
use crate::gateway::session_store::SessionStore;
use crate::routing::session_key::SessionKey;
use crate::scope::authority::{FireAuthority, FireSubject};

const MAX_REASONS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum WakeReason {
    Schedule {
        due_ms: u64,
    },
    TaskSettled {
        task_id: String,
        status: aleph_protocol::loop_wakeups::TaskOutcome,
    },
    ProcessObserved {
        process_id: u64,
        status: String,
    },
    WorkflowObserved {
        run_id: String,
        status: String,
    },
    BatchSettled {
        batch_id: Uuid,
        outcomes: Vec<(Uuid, super::batch::BatchItemStatus)>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopWakeOrigin {
    pub key: LoopKey,
    pub wake_id: Uuid,
    pub run_id: String,
}

struct WakeDispatch {
    origin: LoopWakeOrigin,
    stopping: CancellationToken,
    user_cancelled: Cell<bool>,
}

tokio::task_local! {
    static WAKE_DISPATCH: WakeDispatch;
}

pub(super) async fn dispatch_wake<F: Future>(
    origin: LoopWakeOrigin,
    stopping: CancellationToken,
    run: F,
) -> (F::Output, bool) {
    let dispatch = WakeDispatch {
        origin,
        stopping,
        user_cancelled: Cell::new(false),
    };
    WAKE_DISPATCH
        .scope(dispatch, async {
            let result = run.await;
            (result, WAKE_DISPATCH.with(|wake| wake.user_cancelled.get()))
        })
        .await
}

pub(crate) fn current_origin() -> Option<LoopWakeOrigin> {
    WAKE_DISPATCH.try_with(|wake| wake.origin.clone()).ok()
}

pub(crate) struct WakeCancellation {
    stopping: CancellationToken,
    user_cancelled: OnceLock<bool>,
}

impl WakeCancellation {
    pub(crate) fn current() -> Option<Self> {
        WAKE_DISPATCH
            .try_with(|wake| Self {
                stopping: wake.stopping.clone(),
                user_cancelled: OnceLock::new(),
            })
            .ok()
    }

    pub(crate) fn record_cancellation(&self) -> bool {
        *self
            .user_cancelled
            .get_or_init(|| !self.stopping.is_cancelled())
    }

    pub(crate) fn permit_wait_cancelled(self) {
        WAKE_DISPATCH.with(|wake| wake.user_cancelled.set(self.record_cancellation()));
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct WakeIntent {
    pub origin: LoopWakeOrigin,
    pub reasons: Vec<WakeReason>,
    pub admitted_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunSettlement {
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct WakeUsage {
    pub measured_tokens: u64,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ClosedWake {
    pub origin: LoopWakeOrigin,
    pub at_ms: u64,
}

pub(crate) async fn admit_gateway_wakeup(
    registry: &LoopRegistry,
    origin: &LoopWakeOrigin,
    key: &SessionKey,
    sessions: &dyn SessionStore,
) -> std::result::Result<(), ExecutionError> {
    let row = registry
        .read(&origin.key.session_id)
        .map_err(|error| ExecutionError::Failed(error.to_string()))?
        .filter(|row| matches_wake(&row.state, origin, false))
        .ok_or(ExecutionError::Cancelled)?;
    authority(&row.state, key, sessions).await?;
    let admitted = registry
        .admit_wakeup(origin, crate::session::events::now_ms() as u64)
        .map_err(|error| ExecutionError::Failed(error.to_string()))?;
    admitted.then_some(()).ok_or(ExecutionError::Cancelled)
}

pub(super) async fn authority(
    state: &LoopState,
    key: &SessionKey,
    sessions: &dyn SessionStore,
) -> std::result::Result<FireAuthority, ExecutionError> {
    let principal = state
        .creator_principal
        .as_deref()
        .ok_or(ExecutionError::Cancelled)?;
    let session = sessions
        .get_metadata(key)
        .await
        .map_err(|error| ExecutionError::Failed(error.to_string()))?
        .filter(|session| super::control::binding_matches(state, session, principal))
        .ok_or(ExecutionError::Cancelled)?;
    let authority = crate::scope::authority::resolve(&FireSubject {
        owner: session.owner_user_id.as_deref(),
        scope: session.scope_id.as_deref(),
        author: Some(principal),
        carried_role: state.creator_role.as_deref(),
    });
    match authority {
        FireAuthority::Granted(_) => Ok(authority),
        FireAuthority::Unknown(_) => Err(ExecutionError::Failed(
            "Wakeup creator could not be verified".into(),
        )),
        FireAuthority::Legacy | FireAuthority::Refused(_) => Err(ExecutionError::Cancelled),
    }
}

impl LoopRegistry {
    pub(super) fn commit_workflow(
        &self,
        key: &LoopKey,
        expected: &super::workflow::WorkflowWatch,
        next: super::workflow::WorkflowWatch,
        reason: Option<WakeReason>,
    ) -> Result<()> {
        self.store.change(&key.session_id, |row| {
            let Some(state) = row.as_mut().filter(|state| {
                state.instance == key.instance_id && state.workflow_watch.as_ref() == Some(expected)
            }) else {
                return;
            };
            if reason.is_some() && !state.is_adjustable() {
                return;
            }
            let pause = next.requires_confirmation() && state.status == LoopStatus::Active;
            state.workflow_watch = Some(next);
            if pause {
                super::transition_row(
                    row,
                    Some(key.instance_id),
                    LoopStatus::Paused,
                    Some("Legacy workflow needs a new authorized start".into()),
                );
            } else if let Some(reason) = reason {
                record(state, reason);
            }
        })
    }

    pub(super) fn observe_process(
        &self,
        key: &LoopKey,
        expected: &super::monitor::ProcessWatch,
        observation: crate::builtin_tools::process_registry::ProcessObservation,
    ) -> Result<()> {
        self.store.change(&key.session_id, |row| {
            let Some(state) = row.as_mut().filter(|state| {
                state.instance == key.instance_id
                    && (state.is_adjustable() || expected.owned_pending())
                    && state.process_watch.as_ref() == Some(expected)
            }) else {
                return;
            };
            let adjustable = state.is_adjustable();
            let Some(watch) = &mut state.process_watch else {
                return;
            };
            if let Some(reason) = watch
                .sample(observation, std::time::Instant::now())
                .filter(|_| adjustable)
            {
                record(state, reason);
            }
        })
    }

    pub(super) fn observe_task(
        &self,
        key: &LoopKey,
        expected: &super::task_events::TaskWatch,
        observation: super::task_events::TaskWatchObservation,
    ) -> Result<()> {
        self.update_task_watch(key, expected, |watch| {
            watch.status = observation.status.as_str().into();
            observation.outcome.map(|status| {
                watch.settled = true;
                WakeReason::TaskSettled {
                    task_id: watch.task_id.clone(),
                    status,
                }
            })
        })
    }

    pub(super) fn withdraw_task_source(
        &self,
        key: &LoopKey,
        expected: &super::task_events::TaskWatch,
    ) -> Result<()> {
        self.update_task_watch(key, expected, |watch| {
            watch.settled = true;
            watch.status = "source_withdrawn".into();
            None
        })
    }

    fn update_task_watch(
        &self,
        key: &LoopKey,
        expected: &super::task_events::TaskWatch,
        update: impl FnOnce(&mut super::task_events::TaskWatch) -> Option<WakeReason>,
    ) -> Result<()> {
        self.store.change(&key.session_id, |row| {
            let Some(state) = row.as_mut().filter(|state| {
                state.instance == key.instance_id
                    && state.is_adjustable()
                    && !expected.settled
                    && state.task_watch.as_ref() == Some(expected)
            }) else {
                return;
            };
            if let Some(reason) = state.task_watch.as_mut().and_then(update) {
                record(state, reason);
            }
        })
    }

    pub(super) fn clock_due(
        &self,
        session_id: &str,
        instance: u64,
        now: u64,
    ) -> Result<Option<(LoopState, WakeIntent)>> {
        self.store.change(session_id, |row| {
            let state = row
                .as_mut()
                .filter(|state| state.instance == instance && state.is_active())?;
            if let Some(reason) = stop_reason(state, now) {
                end(state, reason);
                return None;
            }
            if state.next_wake_ms.is_none() && state.wakeup.is_none() {
                state.next_wake_ms = next_after(&state.cadence, state.created_at_ms, now);
            }
            if let Some(due_ms) = state.next_wake_ms.filter(|due| *due <= now) {
                state.next_wake_ms = match state.cadence {
                    Cadence::ModelPaced { .. } => None,
                    _ => next_after(&state.cadence, state.created_at_ms, now),
                };
                record(state, WakeReason::Schedule { due_ms });
            }
            state
                .wakeup
                .as_ref()
                .filter(|wake| wake.admitted_at_ms.is_none())
                .map(|wake| (state.clone(), wake.clone()))
        })
    }

    pub(crate) fn admit_wakeup(&self, origin: &LoopWakeOrigin, now: u64) -> Result<bool> {
        self.store.change(&origin.key.session_id, |row| {
            let Some(state) = row
                .as_mut()
                .filter(|state| state.is_active() && matches_wake(state, origin, false))
            else {
                return false;
            };
            if let Some(reason) = stop_reason(state, now) {
                end(state, reason);
                return false;
            }
            if over_wakeup_budget(state) {
                end(state, "Session wakeup reached its token budget".into());
                return false;
            }
            if let Some(wake) = state.wakeup.as_mut() {
                wake.admitted_at_ms = Some(now);
            }
            state.iterations_used = state.iterations_used.saturating_add(1);
            true
        })
    }

    pub(super) fn settle_wakeup(
        &self,
        origin: &LoopWakeOrigin,
        outcome: RunSettlement,
        now: u64,
        usage: WakeUsage,
    ) -> Result<bool> {
        self.store.change(&origin.key.session_id, |row| {
            let Some(state) = row
                .as_mut()
                .filter(|state| matches_wake(state, origin, true))
            else {
                return false;
            };
            state.wakeup = None;
            state.last_wake = Some(ClosedWake {
                origin: origin.clone(),
                at_ms: now,
            });
            state.settled_tokens = state.settled_tokens.saturating_add(usage.measured_tokens);
            let uncertain_budget = state.token_budget.is_some() && !usage.complete;
            state.token_budget_needs_confirmation |= uncertain_budget;
            if !state.is_active() {
                if state.status == LoopStatus::Paused {
                    state.wakeup = state.deferred_wake.take();
                } else {
                    state.deferred_wake = None;
                }
                return true;
            }
            if outcome != RunSettlement::Completed || uncertain_budget {
                state.status = LoopStatus::Paused;
                state.stop_reason = Some(if uncertain_budget {
                    "Session wakeup token usage is uncertain. Confirm a token budget to resume."
                        .into()
                } else {
                    format!("Session wakeup run settled as {outcome:?}")
                });
                state.next_wake_ms = None;
                state.wakeup = state.deferred_wake.take();
            } else if over_wakeup_budget(state) {
                end(state, "Session wakeup reached its token budget".into());
            } else if let Some(reason) = stop_reason(state, now) {
                end(state, reason);
            } else {
                state.wakeup = state.deferred_wake.take();
                if matches!(state.cadence, Cadence::ModelPaced { .. })
                    && state.next_wake_ms.is_none()
                {
                    state.next_wake_ms = next_after(&state.cadence, state.created_at_ms, now);
                }
            }
            true
        })
    }

    pub(super) fn deny_pending(&self, origin: &LoopWakeOrigin, reason: &str) -> Result<()> {
        self.store.change(&origin.key.session_id, |row| {
            if let Some(state) = row
                .as_mut()
                .filter(|state| matches_wake(state, origin, false))
            {
                end(state, reason.to_owned());
            }
        })
    }

    pub(super) fn cancel_pending(&self, dispatched: &WakeIntent, now: u64) -> Result<()> {
        let origin = &dispatched.origin;
        self.store.change(&origin.key.session_id, |row| {
            if let Some(state) = row
                .as_mut()
                .filter(|state| state.is_active() && matches_wake(state, origin, false))
            {
                state.status = LoopStatus::Paused;
                state.stop_reason = Some("Session wakeup cancelled before admission".into());
                state.last_wake = Some(ClosedWake {
                    origin: origin.clone(),
                    at_ms: now,
                });
                let pending = state.wakeup.take();
                state.wakeup = state.deferred_wake.take();
                state.next_wake_ms = None;
                for reason in pending.into_iter().flat_map(|wake| wake.reasons) {
                    if !matches!(reason, WakeReason::Schedule { .. })
                        && !dispatched.reasons.contains(&reason)
                    {
                        record(state, reason);
                    }
                }
            }
        })
    }

    pub(super) fn pause_pending(&self, origin: &LoopWakeOrigin, reason: String) -> Result<()> {
        self.store.change(&origin.key.session_id, |row| {
            if let Some(state) = row
                .as_mut()
                .filter(|state| state.is_active() && matches_wake(state, origin, false))
            {
                state.status = LoopStatus::Paused;
                state.stop_reason = Some(reason);
                // A refused desktop admission consumed neither the input nor the iteration.
                if SessionKey::from_key_string(&state.session_id)
                    .as_ref()
                    .is_some_and(crate::gateway::handoff::desktop_key)
                {
                    return;
                }
                state.wakeup = None;
                state.deferred_wake = None;
                state.next_wake_ms = None;
            }
        })
    }

    pub(super) fn repair_clock(&self, session_id: &str, instance: u64, now: u64) -> Result<()> {
        self.store.change(session_id, |row| {
            let Some(state) = row
                .as_mut()
                .filter(|state| state.instance == instance && state.is_active())
            else {
                return;
            };
            let missed = state.next_wake_ms.is_some_and(|due| due <= now);
            if missed
                && matches!(state.cadence, Cadence::ModelPaced { .. })
                && state.wakeup.is_none()
            {
                state.status = LoopStatus::Paused;
                state.stop_reason =
                    Some("Adaptive wake was missed while the Gateway was offline".into());
                state.next_wake_ms = None;
            } else if missed || state.next_wake_ms.is_none() {
                state.next_wake_ms = next_after(&state.cadence, state.created_at_ms, now);
            }
        })
    }
}

fn matches_wake(state: &LoopState, origin: &LoopWakeOrigin, admitted: bool) -> bool {
    state.instance == origin.key.instance_id
        && state
            .wakeup
            .as_ref()
            .is_some_and(|wake| &wake.origin == origin && wake.admitted_at_ms.is_some() == admitted)
}

pub(super) fn record(state: &mut LoopState, reason: WakeReason) {
    let target = if state
        .wakeup
        .as_ref()
        .is_some_and(|wake| wake.admitted_at_ms.is_some())
    {
        &mut state.deferred_wake
    } else {
        &mut state.wakeup
    };
    let wake = target.get_or_insert_with(|| WakeIntent {
        origin: LoopWakeOrigin {
            key: LoopKey {
                session_id: state.session_id.clone(),
                instance_id: state.instance,
            },
            wake_id: Uuid::new_v4(),
            run_id: Uuid::new_v4().to_string(),
        },
        reasons: Vec::new(),
        admitted_at_ms: None,
    });
    // A busy conversation needs only one clock notification. Keep space for
    // a task or other state change arriving while that notification is queued.
    if matches!(reason, WakeReason::Schedule { .. }) {
        if let Some(existing) = wake
            .reasons
            .iter_mut()
            .find(|reason| matches!(reason, WakeReason::Schedule { .. }))
        {
            *existing = reason;
            return;
        }
    }
    if wake.reasons.len() < MAX_REASONS && !wake.reasons.contains(&reason) {
        wake.reasons.push(reason);
    }
}

fn over_wakeup_budget(state: &LoopState) -> bool {
    state
        .token_budget
        .is_some_and(|budget| state.settled_tokens > budget)
}

fn stop_reason(state: &LoopState, now: u64) -> Option<String> {
    if state.deadline_ms.is_some_and(|deadline| now > deadline) {
        Some("Session wakeup reached its deadline".into())
    } else if state
        .max_iterations
        .is_some_and(|max| state.iterations_used >= max)
        && !state
            .wakeup
            .as_ref()
            .is_some_and(|wake| wake.admitted_at_ms.is_some())
    {
        Some("Session wakeup reached its iteration cap".into())
    } else {
        None
    }
}

fn end(state: &mut LoopState, reason: String) {
    state.status = LoopStatus::Stopped;
    state.stop_reason = Some(reason);
    state.next_wake_ms = None;
    state.deferred_wake = None;
    if !state
        .wakeup
        .as_ref()
        .is_some_and(|wake| wake.admitted_at_ms.is_some())
    {
        state.wakeup = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_usage_stays_paused_and_is_counted_once_after_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("loops.db");
        let registry =
            LoopRegistry::with_store(super::super::LoopStore::open(&database).unwrap()).unwrap();
        let mut state = LoopState::new("session", "check", Cadence::Fixed { interval_ms: 10 }, 100)
            .with_token_budget(Some(500));
        state.creator_principal = Some("creator".into());
        state.next_wake_ms = Some(110);
        let instance = registry
            .try_put(state, None)
            .unwrap()
            .unwrap()
            .state
            .instance;
        let (_, wake) = registry
            .clock_due("session", instance, 110)
            .unwrap()
            .unwrap();
        assert!(registry.admit_wakeup(&wake.origin, 110).unwrap());
        drop(registry);

        let registry =
            LoopRegistry::with_store(super::super::LoopStore::open(&database).unwrap()).unwrap();
        let usage = WakeUsage {
            measured_tokens: 20,
            complete: false,
        };
        assert!(registry
            .settle_wakeup(&wake.origin, RunSettlement::Interrupted, 120, usage)
            .unwrap());
        assert!(!registry
            .settle_wakeup(&wake.origin, RunSettlement::Interrupted, 120, usage)
            .unwrap());
        let state = registry.get("session").unwrap();
        assert_eq!(state.status, LoopStatus::Paused);
        assert_eq!(state.iterations_used, 1);
        assert_eq!(state.settled_tokens, 20);
        assert!(state.token_budget_needs_confirmation);
        assert_eq!(state.last_wake.unwrap().origin, wake.origin);
    }

    #[test]
    fn dispatch_snapshot_and_admission_follow_prompt_edits() {
        let registry = LoopRegistry::default();
        let mut state = LoopState::new(
            "session",
            "original",
            Cadence::Fixed { interval_ms: 10 },
            100,
        );
        state.creator_principal = Some("creator".into());
        state.next_wake_ms = Some(110);
        let snapshot = registry.try_put(state, None).unwrap().unwrap().state;
        let instance = snapshot.instance;
        assert!(registry.commit_field_update(snapshot.with_prompt("edited"), true));

        let (dispatch, pending) = registry
            .clock_due("session", instance, 110)
            .unwrap()
            .unwrap();
        assert_eq!(dispatch.prompt, "edited");
        let reason = WakeReason::TaskSettled {
            task_id: "task-1".into(),
            status: aleph_protocol::loop_wakeups::TaskOutcome::Completed,
        };
        registry
            .store
            .change("session", |row| {
                record(row.as_mut().unwrap(), reason.clone())
            })
            .unwrap();
        assert!(registry.commit_field_update(dispatch.with_prompt("latest"), true));
        assert!(!registry.admit_wakeup(&pending.origin, 111).unwrap());

        let (dispatch, replacement) = registry
            .clock_due("session", instance, 111)
            .unwrap()
            .unwrap();
        assert_eq!(dispatch.prompt, "latest");
        assert_eq!(replacement.reasons, vec![reason]);
        assert_ne!(pending.origin, replacement.origin);
        assert!(registry.admit_wakeup(&replacement.origin, 111).unwrap());
    }

    #[test]
    fn rejected_desktop_wake_keeps_input_until_resume() {
        let registry = LoopRegistry::default();
        let session =
            SessionKey::desktop_chat("main", "123456789abcdef0123456789abcdef0").to_key_string();
        let mut state = LoopState::new(&session, "check", Cadence::Fixed { interval_ms: 10 }, 100);
        state.creator_principal = Some("creator".into());
        state.next_wake_ms = Some(110);
        let instance = registry
            .try_put(state, None)
            .unwrap()
            .unwrap()
            .state
            .instance;
        let (_, due) = registry
            .clock_due(&session, instance, 110)
            .unwrap()
            .unwrap();
        registry
            .pause_pending(&due.origin, "agent unavailable".into())
            .unwrap();
        assert!(!registry.admit_wakeup(&due.origin, 111).unwrap());
        let paused = registry.get(&session).unwrap();
        assert_eq!(paused.wakeup.as_ref(), Some(&due));
        assert_eq!(paused.iterations_used, 0);
        registry.transition_for(&session, instance, LoopStatus::Active, None);
        assert!(registry.admit_wakeup(&due.origin, 112).unwrap());
        assert!(!registry.admit_wakeup(&due.origin, 113).unwrap());
    }

    #[test]
    fn pause_reissues_committed_event_without_reusing_a_pending_schedule_permit() {
        let registry = LoopRegistry::default();
        let mut state = LoopState::new("session", "check", Cadence::Fixed { interval_ms: 10 }, 100);
        state.creator_principal = Some("creator".into());
        state.next_wake_ms = Some(110);
        let row = registry.try_put(state, None).unwrap().unwrap();
        let instance = row.state.instance;
        let (_, before) = registry
            .clock_due("session", instance, 110)
            .unwrap()
            .unwrap();
        let reason = WakeReason::TaskSettled {
            task_id: "task-1".into(),
            status: aleph_protocol::loop_wakeups::TaskOutcome::Completed,
        };
        registry
            .store
            .change("session", |row| {
                record(row.as_mut().unwrap(), reason.clone());
            })
            .unwrap();
        registry.transition_for("session", instance, LoopStatus::Paused, None);
        assert!(!registry.admit_wakeup(&before.origin, 111).unwrap());
        let paused = registry.get("session").unwrap();
        let replacement = paused.wakeup.unwrap();
        assert_ne!(before.origin, replacement.origin);
        assert_eq!(replacement.reasons, vec![reason]);
        assert_eq!(paused.iterations_used, 0);
        registry.transition_for("session", instance, LoopStatus::Active, None);
        assert!(registry.admit_wakeup(&replacement.origin, 112).unwrap());
    }

    #[test]
    fn one_pending_wake_survives_multiple_due_slots_and_consumes_an_iteration_on_admission() {
        let registry = LoopRegistry::default();
        let mut state = LoopState::new("session", "check", Cadence::Fixed { interval_ms: 10 }, 100);
        state.next_wake_ms = Some(110);
        let row = registry.try_put(state, None).unwrap().unwrap();
        let instance = row.state.instance;
        let (_, first) = registry
            .clock_due("session", instance, 110)
            .unwrap()
            .unwrap();
        let (_, retry) = registry
            .clock_due("session", instance, 121)
            .unwrap()
            .unwrap();
        assert_eq!(first.origin, retry.origin);
        assert_eq!(retry.reasons, vec![WakeReason::Schedule { due_ms: 120 }]);
        registry
            .store
            .change("session", |row| {
                record(
                    row.as_mut().unwrap(),
                    WakeReason::TaskSettled {
                        task_id: "task-1".into(),
                        status: aleph_protocol::loop_wakeups::TaskOutcome::Completed,
                    },
                );
            })
            .unwrap();
        let (_, mixed) = registry
            .clock_due("session", instance, 122)
            .unwrap()
            .unwrap();
        assert_eq!(first.origin, mixed.origin);
        assert_eq!(mixed.reasons.len(), 2);
        assert_eq!(registry.get("session").unwrap().iterations_used, 0);
        assert!(registry.admit_wakeup(&first.origin, 121).unwrap());
        assert!(!registry.admit_wakeup(&first.origin, 121).unwrap());
        let usage = WakeUsage {
            measured_tokens: 120,
            complete: true,
        };
        assert!(registry
            .settle_wakeup(&first.origin, RunSettlement::Completed, 122, usage)
            .unwrap());
        assert!(!registry
            .settle_wakeup(&first.origin, RunSettlement::Completed, 122, usage)
            .unwrap());
        assert_eq!(registry.get("session").unwrap().settled_tokens, 120);
        assert_eq!(registry.get("session").unwrap().iterations_used, 1);
    }
}
