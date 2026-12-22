//! Durable supervision for explicitly independent native subagent requests.

use aleph_protocol::loop_wakeups::{BatchItem, LoopKey};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::wakeups::{record, WakeReason};
use super::{Cadence, LoopRegistry, LoopStatus};
use crate::agents::background_persistence::settled_label;
use crate::agents::background_tracker::BackgroundAgentTracker;
use crate::error::Result;

pub(super) const MAX_BATCH_ITEMS: usize = 32;
const MAX_IN_FLIGHT: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BatchItemStatus {
    Pending,
    Dispatching,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Interrupted,
}

impl BatchItemStatus {
    pub(super) fn terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Cancelled | Self::Interrupted
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct BatchDispatch {
    pub(super) id: Uuid,
    pub(super) input: BatchItem,
    pub(super) status: BatchItemStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BatchWatch {
    id: Uuid,
    pub(super) items: Vec<BatchDispatch>,
    wake_recorded: bool,
}

impl BatchDispatch {
    pub(super) fn observe(
        &self,
        tracker: &BackgroundAgentTracker,
        session_id: &str,
    ) -> BatchItemStatus {
        let id = self.id.to_string();
        let scope = Some(session_id);
        if tracker.running_meta(&id, scope).is_some() {
            return BatchItemStatus::Running;
        }
        match tracker
            .store()
            .lookup(&id, scope)
            .map(|run| settled_label(&run.record))
        {
            Some("completed") => BatchItemStatus::Succeeded,
            Some("failed" | "timed_out") => BatchItemStatus::Failed,
            Some("cancelled") => BatchItemStatus::Cancelled,
            Some("interrupted_by_restart" | "effect_outcome_unknown" | "settled_unknown") => {
                BatchItemStatus::Interrupted
            }
            _ => match tracker.result_snapshot(&id, scope) {
                Some(result)
                    if matches!(
                        result.outcome,
                        crate::agents::background_tracker::CompletedOutcome::Ok { .. }
                    ) =>
                {
                    BatchItemStatus::Succeeded
                }
                Some(_) => BatchItemStatus::Failed,
                None => BatchItemStatus::Interrupted,
            },
        }
    }
}

impl BatchWatch {
    pub(super) fn new(items: Vec<BatchItem>) -> std::result::Result<Self, String> {
        if !(1..=MAX_BATCH_ITEMS).contains(&items.len()) {
            return Err(format!(
                "A batch requires 1 to {MAX_BATCH_ITEMS} independent items"
            ));
        }
        if items.iter().any(|item| item.task.trim().is_empty()) {
            return Err("Every batch item needs a task".into());
        }
        Ok(Self {
            id: Uuid::new_v4(),
            items: items
                .into_iter()
                .map(|input| BatchDispatch {
                    id: Uuid::new_v4(),
                    input,
                    status: BatchItemStatus::Pending,
                })
                .collect(),
            wake_recorded: false,
        })
    }

    pub(crate) fn cadence(&self) -> Cadence {
        Cadence::Batch { id: self.id }
    }

    pub(crate) fn cleanup_pending(&self) -> bool {
        self.items.iter().any(|item| {
            matches!(
                item.status,
                BatchItemStatus::Dispatching | BatchItemStatus::Running
            )
        })
    }

    pub(crate) fn unfinished(&self) -> bool {
        self.items.iter().any(|item| !item.status.terminal())
    }

    pub(super) fn summary(&self) -> String {
        let finished = self
            .items
            .iter()
            .filter(|item| item.status.terminal())
            .count();
        format!("{finished}/{} settled", self.items.len())
    }
}

impl LoopRegistry {
    pub(super) fn reserve_batch_items(
        &self,
        key: &LoopKey,
        limit: usize,
    ) -> Result<Vec<BatchDispatch>> {
        self.store.change(&key.session_id, |row| {
            let Some(batch) = row
                .as_mut()
                .filter(|row| row.instance == key.instance_id && row.status == LoopStatus::Active)
                .and_then(|row| row.batch_watch.as_mut())
            else {
                return Vec::new();
            };
            let active = batch
                .items
                .iter()
                .filter(|item| {
                    matches!(
                        item.status,
                        BatchItemStatus::Dispatching | BatchItemStatus::Running
                    )
                })
                .count();
            batch
                .items
                .iter_mut()
                .filter(|item| item.status == BatchItemStatus::Pending)
                .take(limit.min(MAX_IN_FLIGHT.saturating_sub(active)))
                .map(|item| {
                    item.status = BatchItemStatus::Dispatching;
                    item.clone()
                })
                .collect()
        })
    }

    pub(super) fn pause_batch_dispatch(&self, key: &LoopKey, id: Uuid, reason: &str) -> Result<()> {
        self.store.change(&key.session_id, |row| {
            let Some(state) = row
                .as_mut()
                .filter(|state| state.instance == key.instance_id && state.is_adjustable())
            else {
                return;
            };
            let Some(dispatch) = state.batch_watch.as_mut().and_then(|batch| {
                batch
                    .items
                    .iter_mut()
                    .find(|item| item.id == id && item.status == BatchItemStatus::Dispatching)
            }) else {
                return;
            };
            dispatch.status = BatchItemStatus::Pending;
            state.status = LoopStatus::Paused;
            state.stop_reason = Some(reason.into());
        })
    }

    pub(super) fn settle_batch_item(
        &self,
        key: &LoopKey,
        id: Uuid,
        status: BatchItemStatus,
    ) -> Result<()> {
        self.store.change(&key.session_id, |row| {
            let Some(row) = row.as_mut().filter(|row| row.instance == key.instance_id) else {
                return;
            };
            let adjustable = row.is_adjustable();
            let Some(batch) = row.batch_watch.as_mut() else {
                return;
            };
            let Some(item) = batch.items.iter_mut().find(|item| item.id == id) else {
                return;
            };
            if item.status.terminal() || status == BatchItemStatus::Pending {
                return;
            }
            if item.status == BatchItemStatus::Pending
                && (status != BatchItemStatus::Cancelled || row.status != LoopStatus::Stopped)
            {
                return;
            }
            item.status = status;
            if !batch.unfinished() && !batch.wake_recorded && adjustable {
                batch.wake_recorded = true;
                let reason = WakeReason::BatchSettled {
                    batch_id: batch.id,
                    outcomes: batch
                        .items
                        .iter()
                        .map(|item| (item.id, item.status))
                        .collect(),
                };
                record(row, reason);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::looping::LoopState;

    fn items(count: usize) -> Vec<BatchItem> {
        (0..count)
            .map(|i| BatchItem {
                task: format!("item {i}"),
                agent_type: None,
                model: Some("test-model".into()),
                timeout_secs: None,
                context_summary: None,
                context: None,
            })
            .collect()
    }

    #[test]
    fn refused_batch_registration_retries_only_unlaunched_items() {
        let registry = LoopRegistry::default();
        let watch = BatchWatch::new(items(2)).unwrap();
        let mut row = LoopState::new("s", "goal", watch.cadence(), 1);
        row.batch_watch = Some(watch);
        let instance_id = registry.try_put(row, None).unwrap().unwrap().state.instance;
        let key = LoopKey {
            session_id: "s".into(),
            instance_id,
        };
        let dispatches = registry.reserve_batch_items(&key, 2).unwrap();
        let first = dispatches[0].id;
        let second = dispatches[1].id;
        registry
            .settle_batch_item(&key, first, BatchItemStatus::Running)
            .unwrap();
        registry
            .pause_batch_dispatch(&key, second, "changed")
            .unwrap();
        assert!(registry.reserve_batch_items(&key, 2).unwrap().is_empty());
        assert_eq!(
            registry.get("s").unwrap().stop_reason.as_deref(),
            Some("changed")
        );
        registry.transition_for("s", instance_id, LoopStatus::Active, None);
        let retry = registry.reserve_batch_items(&key, 2).unwrap();
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].id, second);
        registry
            .settle_batch_item(&key, second, BatchItemStatus::Cancelled)
            .unwrap();
        registry
            .pause_batch_dispatch(&key, second, "late refusal")
            .unwrap();
        assert!(registry.get("s").unwrap().is_active());
        assert!(registry.reserve_batch_items(&key, 2).unwrap().is_empty());
    }

    #[test]
    fn batch_reserves_eight_and_reports_one_settlement() {
        assert!(BatchWatch::new(items(33)).is_err());
        let registry = LoopRegistry::default();
        let watch = BatchWatch::new(items(32)).unwrap();
        let mut row = LoopState::new("s", "goal", watch.cadence(), 1);
        row.batch_watch = Some(watch);
        let instance_id = registry.try_put(row, None).unwrap().unwrap().state.instance;
        let key = LoopKey {
            session_id: "s".into(),
            instance_id,
        };
        for _ in 0..4 {
            let dispatches = registry.reserve_batch_items(&key, usize::MAX).unwrap();
            assert_eq!(dispatches.len(), 8);
            assert!(registry
                .reserve_batch_items(&key, usize::MAX)
                .unwrap()
                .is_empty());
            for dispatch in dispatches {
                assert_eq!(dispatch.input.model.as_deref(), Some("test-model"));
                registry
                    .settle_batch_item(&key, dispatch.id, BatchItemStatus::Succeeded)
                    .unwrap();
            }
        }
        let state = registry.read("s").unwrap().unwrap().state;
        assert!(matches!(
            state.wakeup.unwrap().reasons.as_slice(),
            [WakeReason::BatchSettled { .. }]
        ));
    }
}
