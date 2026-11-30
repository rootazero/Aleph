//! Durable, session-local evidence of a physical tool invocation.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::capability::descriptor::CapabilityId;
use crate::session::events::{EventSeq, SessionEvent, SessionEventRecord, TurnId};
use crate::session::SessionError;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ToolExecutionKey {
    pub turn_id: TurnId,
    pub call_id: String,
}

/// The effective input, only when authorized for the ordinary session log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolExecutionInputEvidence {
    PublicJson(serde_json::Value),
    Withheld,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolExecutionAttempt {
    /// Allocate once inside the owner of one physical invocation.
    pub attempt_id: Uuid,
    pub target: CapabilityId,
    pub input: ToolExecutionInputEvidence,
    pub owner_generation: Option<u64>,
}

/// Observed settlement of an attempt. Failure and cancellation carry no claim
/// about external effects. The refusal is recorded only before handler entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolExecutionSettlement {
    Succeeded,
    Failed,
    AuthorizationRefusedBeforeEntry,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolExecutionCommit {
    Committed,
    /// The fact was present before this write. This grants no handler entry.
    AlreadyRecorded,
    /// This command verified its own exact row after an uncertain commit.
    Reconciled,
}

/// Evidence available to the recovery fold for an unanswered request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolExecutionState {
    Legacy,
    Unadmitted,
    Unknown,
    Settled(ToolExecutionSettlement),
}

pub(crate) fn call_key(event: &SessionEvent) -> Option<(TurnId, &str)> {
    match event {
        SessionEvent::ToolCallRequested {
            turn_id, call_id, ..
        }
        | SessionEvent::ToolCallEffectiveInput {
            turn_id, call_id, ..
        }
        | SessionEvent::ToolResult {
            turn_id, call_id, ..
        }
        | SessionEvent::ToolError {
            turn_id, call_id, ..
        } => Some((*turn_id, call_id)),
        SessionEvent::ToolExecutionTracked { key, .. }
        | SessionEvent::ToolExecutionAdmitted { key, .. }
        | SessionEvent::ToolExecutionSettled { key, .. } => Some((key.turn_id, &key.call_id)),
        _ => None,
    }
}

pub(crate) fn transition_key(event: &SessionEvent) -> Option<&ToolExecutionKey> {
    match event {
        SessionEvent::ToolExecutionAdmitted { key, .. }
        | SessionEvent::ToolExecutionSettled { key, .. } => Some(key),
        _ => None,
    }
}

/// Only the conditional writer can insert transitions. The marker records
/// the producer fence only when its adjacent request is in the same batch.
pub(crate) fn validate_batch(
    events: &[(SessionEvent, i64)],
) -> Result<Vec<&ToolExecutionKey>, SessionError> {
    let mut keys = Vec::new();
    for (index, (event, _)) in events.iter().enumerate() {
        if transition_key(event).is_some() {
            return Err(refused(
                "use commit_tool_execution for admission and settlement",
            ));
        }
        if let SessionEvent::ToolExecutionTracked { key, parent, .. } = event {
            if parent.as_ref() == Some(key)
                || index == 0
                || !matches!(&events[index - 1].0, SessionEvent::ToolCallRequested { turn_id, call_id, .. }
                    if (*turn_id, call_id.as_str()) == (key.turn_id, key.call_id.as_str()))
                || events
                    .iter()
                    .filter(|(event, _)| {
                        matches!(event, SessionEvent::ToolCallRequested { .. })
                            && call_key(event) == Some((key.turn_id, key.call_id.as_str()))
                    })
                    .count()
                    != 1
            {
                return Err(refused("tracking requires one immediately preceding matching request in the same batch"));
            }
            keys.push(key);
        }
    }
    Ok(keys)
}

pub(crate) fn refused(reason: &str) -> SessionError {
    SessionError::Other(format!("tool execution refused: {reason}"))
}

#[derive(Default)]
pub(crate) struct ToolExecutionEvidence<'a> {
    request: Option<EventSeq>,
    tracked: bool,
    protocol: bool,
    conflicted: bool,
    legacy_effective_input: bool,
    delivered: bool,
    attempts: Vec<(&'a ToolExecutionAttempt, Option<ToolExecutionSettlement>)>,
}

impl<'a> ToolExecutionEvidence<'a> {
    pub(crate) fn from_rows(rows: &'a [SessionEventRecord]) -> Self {
        let mut evidence = Self::default();
        for row in rows {
            evidence.observe(row.seq, &row.event);
        }
        evidence
    }

    pub(crate) fn recovery_state(&self, retired: bool) -> ToolExecutionState {
        if retired {
            ToolExecutionState::Unknown
        } else {
            self.state()
        }
    }

    pub(crate) fn request(&self) -> Option<EventSeq> {
        self.request
    }

    pub(crate) fn delivered(&self) -> bool {
        self.delivered
    }

    pub(crate) fn observe(&mut self, seq: EventSeq, event: &'a SessionEvent) {
        match event {
            SessionEvent::ToolCallRequested { .. } => {
                if self.request.replace(seq).is_some() {
                    self.conflicted = true;
                }
            }
            SessionEvent::ToolExecutionTracked { key, parent, .. } => {
                self.protocol = true;
                if self.tracked
                    || self
                        .request
                        .is_none_or(|request| request.checked_add(1) != Some(seq))
                    || parent.as_ref() == Some(key)
                {
                    self.conflicted = true;
                }
                self.tracked = true;
            }
            SessionEvent::ToolExecutionAdmitted { attempt, .. } => {
                self.protocol = true;
                if self.check_admission(attempt) == Ok(false) {
                    self.attempts.push((attempt, None));
                } else {
                    self.conflicted = true;
                }
            }
            SessionEvent::ToolExecutionSettled {
                attempt_id,
                settlement,
                ..
            } => {
                self.protocol = true;
                match self.check_settlement(*attempt_id, *settlement) {
                    Ok(false) => {
                        if let Some((_, observed)) = self.attempts.last_mut() {
                            *observed = Some(*settlement);
                        }
                    }
                    Ok(true) => {}
                    Err(_) => self.conflicted = true,
                }
            }
            SessionEvent::ToolCallEffectiveInput { .. } => self.legacy_effective_input = true,
            SessionEvent::ToolResult { .. } | SessionEvent::ToolError { .. } => {
                self.delivered = true
            }
            _ => {}
        }
    }

    fn state(&self) -> ToolExecutionState {
        if !self.protocol {
            ToolExecutionState::Legacy
        } else if !self.tracked || self.conflicted || self.legacy_effective_input {
            ToolExecutionState::Unknown
        } else {
            match self.attempts.last() {
                None => ToolExecutionState::Unadmitted,
                Some((_, None)) => ToolExecutionState::Unknown,
                Some((_, Some(settlement))) => ToolExecutionState::Settled(*settlement),
            }
        }
    }

    /// `true` means this semantic fact is already recorded. Only `false`
    /// authorizes attempting an append. Timestamps are not lifecycle facts.
    pub(crate) fn check_transition(&self, event: &SessionEvent) -> Result<bool, &'static str> {
        match event {
            SessionEvent::ToolExecutionAdmitted { attempt, .. } => self.check_admission(attempt),
            SessionEvent::ToolExecutionSettled {
                attempt_id,
                settlement,
                ..
            } => self.check_settlement(*attempt_id, *settlement),
            _ => Err("expected an admission or a settlement"),
        }
    }

    fn check_tracking(&self) -> Result<(), &'static str> {
        if !self.tracked || self.conflicted || self.legacy_effective_input {
            return Err("missing or conflicting tracking evidence");
        }
        Ok(())
    }

    fn check_admission(&self, attempt: &ToolExecutionAttempt) -> Result<bool, &'static str> {
        self.check_tracking()?;
        if let Some((existing, _)) = self
            .attempts
            .iter()
            .find(|(existing, _)| existing.attempt_id == attempt.attempt_id)
        {
            return if *existing == attempt {
                Ok(true)
            } else {
                Err("attempt metadata disagrees with durable admission")
            };
        }
        if self.delivered
            || self
                .attempts
                .last()
                .is_some_and(|(_, settled)| settled.is_none())
        {
            return Err("the call is delivered or has an unsettled attempt");
        }
        Ok(false)
    }

    fn check_settlement(
        &self,
        attempt_id: Uuid,
        settlement: ToolExecutionSettlement,
    ) -> Result<bool, &'static str> {
        self.check_tracking()?;
        match self
            .attempts
            .iter()
            .find(|(attempt, _)| attempt.attempt_id == attempt_id)
        {
            Some((_, Some(existing))) if *existing == settlement => Ok(true),
            Some((_, Some(_))) => Err("settlement disagrees with durable receipt"),
            Some((_, None)) => Ok(false),
            None => Err("settlement has no matching admitted attempt"),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::events::{durability_of, Durability, SessionEvent};
    use crate::session::store::{migrate_add_session_events, SqliteEventStore};
    use crate::session::{InProcessActorSessionService, SessionId, SessionService};
    use std::sync::Arc;
    use uuid::Uuid;

    fn request(key: &ToolExecutionKey) -> SessionEvent {
        SessionEvent::ToolCallRequested {
            turn_id: key.turn_id,
            call_id: key.call_id.clone(),
            name: "test_tool".into(),
            input: serde_json::json!({}),
            identity: None,
            at: 1,
        }
    }

    fn tracked(key: &ToolExecutionKey) -> SessionEvent {
        SessionEvent::ToolExecutionTracked {
            key: key.clone(),
            parent: None,
            at: 1,
        }
    }

    fn admission(key: &ToolExecutionKey, attempt_id: Uuid) -> SessionEvent {
        SessionEvent::ToolExecutionAdmitted {
            key: key.clone(),
            attempt: ToolExecutionAttempt {
                attempt_id,
                target: crate::capability::descriptor::CapabilityId {
                    namespace: "aleph/tools".into(),
                    name: "test_tool".into(),
                },
                input: ToolExecutionInputEvidence::PublicJson(
                    serde_json::json!({"rewritten": true}),
                ),
                owner_generation: Some(9),
            },
            at: 2,
        }
    }

    fn settlement(
        key: &ToolExecutionKey,
        attempt_id: Uuid,
        settlement: ToolExecutionSettlement,
    ) -> SessionEvent {
        SessionEvent::ToolExecutionSettled {
            key: key.clone(),
            attempt_id,
            settlement,
            at: 3,
        }
    }

    fn key() -> ToolExecutionKey {
        ToolExecutionKey {
            turn_id: Uuid::new_v4(),
            call_id: "call".into(),
        }
    }

    #[test]
    fn protocol_starts_with_barrier_and_keeps_legacy_request_decoding() {
        let key = key();
        let attempt_id = Uuid::new_v4();
        for event in [
            tracked(&key),
            admission(&key, attempt_id),
            settlement(&key, attempt_id, ToolExecutionSettlement::Succeeded),
        ] {
            assert_eq!(durability_of(&event), Durability::Barrier);
            assert!(!crate::session::events::ignorable(&event));
        }
        let legacy = serde_json::json!({"type": "tool_call_requested", "turn_id": key.turn_id, "call_id": key.call_id, "name": "test_tool", "input": {}, "at": 1});
        assert!(matches!(
            serde_json::from_value::<SessionEvent>(legacy).unwrap(),
            SessionEvent::ToolCallRequested { identity: None, .. }
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sqlite_grants_only_one_contender_and_only_records_consistent_settlement() {
        let db = tempfile::NamedTempFile::new().unwrap();
        let first_conn = rusqlite::Connection::open(db.path()).unwrap();
        migrate_add_session_events(&first_conn).unwrap();
        let first = InProcessActorSessionService::new(Arc::new(SqliteEventStore::new(first_conn)));
        let second = InProcessActorSessionService::new(Arc::new(SqliteEventStore::new(
            rusqlite::Connection::open(db.path()).unwrap(),
        )));
        let session = SessionId::ephemeral("tool-execution");
        let key = key();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        assert!(first
            .commit_tool_execution(&session, admission(&key, a))
            .await
            .is_err());
        first
            .emit_batch(&session, vec![request(&key), tracked(&key)], None)
            .await
            .unwrap();
        let (left, right) = tokio::join!(
            first.commit_tool_execution(&session, admission(&key, a)),
            second.commit_tool_execution(&session, admission(&key, b))
        );
        let winner = match (left, right) {
            (Ok(ToolExecutionCommit::Committed), Err(_)) => a,
            (Err(_), Ok(ToolExecutionCommit::Committed)) => b,
            other => panic!("expected one admitted contender, got {other:?}"),
        };
        assert_eq!(
            second
                .commit_tool_execution(&session, admission(&key, winner))
                .await
                .unwrap(),
            ToolExecutionCommit::AlreadyRecorded
        );
        let receipt = || {
            settlement(
                &key,
                winner,
                ToolExecutionSettlement::AuthorizationRefusedBeforeEntry,
            )
        };
        assert_eq!(
            first
                .commit_tool_execution(&session, receipt())
                .await
                .unwrap(),
            ToolExecutionCommit::Committed
        );
        assert_eq!(
            second
                .commit_tool_execution(&session, receipt())
                .await
                .unwrap(),
            ToolExecutionCommit::AlreadyRecorded
        );
        assert!(second
            .commit_tool_execution(
                &session,
                settlement(&key, winner, ToolExecutionSettlement::Succeeded)
            )
            .await
            .is_err());
        let rows = first.get_events(&session, None, None).await.unwrap();
        assert_eq!(rows.len(), 4);
    }

    fn sqlite_store() -> Arc<SqliteEventStore> {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        Arc::new(SqliteEventStore::new(conn))
    }

    fn records(events: Vec<SessionEvent>) -> Vec<SessionEventRecord> {
        events
            .into_iter()
            .enumerate()
            .map(|(i, event)| SessionEventRecord {
                seq: i as EventSeq + 1,
                event,
                created_at_ms: 1,
            })
            .collect()
    }

    #[test]
    fn reducer_and_repair_share_the_proven_execution_state() {
        use crate::session::{reduce_run, repairs_for};
        let key = key();
        let attempt = Uuid::new_v4();
        let receipt = || settlement(&key, attempt, ToolExecutionSettlement::Succeeded);
        let cases = [
            (
                vec![request(&key)],
                ToolExecutionState::Legacy,
                "OUTCOME UNKNOWN",
            ),
            (
                vec![request(&key), tracked(&key)],
                ToolExecutionState::Unadmitted,
                "did not cross the protected dispatch boundary",
            ),
            (
                vec![request(&key), tracked(&key), admission(&key, attempt)],
                ToolExecutionState::Unknown,
                "OUTCOME UNKNOWN",
            ),
            (
                vec![
                    request(&key),
                    tracked(&key),
                    admission(&key, attempt),
                    receipt(),
                ],
                ToolExecutionState::Settled(ToolExecutionSettlement::Succeeded),
                "deliverable output is unavailable",
            ),
            (
                vec![
                    request(&key),
                    tracked(&key),
                    admission(&key, attempt),
                    receipt(),
                    settlement(&key, attempt, ToolExecutionSettlement::Failed),
                ],
                ToolExecutionState::Unknown,
                "OUTCOME UNKNOWN",
            ),
            (
                vec![request(&key), request(&key), tracked(&key)],
                ToolExecutionState::Unknown,
                "OUTCOME UNKNOWN",
            ),
            (
                vec![request(&key), receipt()],
                ToolExecutionState::Unknown,
                "OUTCOME UNKNOWN",
            ),
        ];
        for (events, state, text) in cases {
            let reduced = reduce_run(&records(events)).unwrap();
            assert_eq!(reduced.dangling.len(), 1);
            assert_eq!(reduced.dangling[0].execution, state);
            assert_eq!(reduced.dangling[0].effective_input, None);
            assert!(
                matches!(repairs_for(&reduced, None).as_slice(), [SessionEvent::ToolError { error, .. }] if error.contains(text))
            );
        }
    }

    #[tokio::test]
    async fn sqlite_requires_a_co_committed_pair_and_the_conditional_writer() {
        use crate::session::SessionEventStore;
        let store = sqlite_store();
        let service = InProcessActorSessionService::new(store.clone());
        let session = SessionId::ephemeral("tracked-pair");
        let key = key();
        let event = admission(&key, Uuid::new_v4());
        assert!(service.emit_event(&session, tracked(&key)).await.is_err());
        assert!(store.load_all_events(&session).await.unwrap().is_empty());
        service
            .emit_batch(&session, vec![request(&key), tracked(&key)], None)
            .await
            .unwrap();
        assert!(service
            .emit_batch(&session, vec![request(&key), tracked(&key)], None)
            .await
            .is_err());
        assert!(service.emit_event(&session, event.clone()).await.is_err());
        assert!(store.append(&session, 3, &event, 1).await.is_err());
        assert!(service
            .commit_tool_execution(&session, tracked(&key))
            .await
            .is_err());
        assert_eq!(store.load_all_events(&session).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn sqlite_recovery_answers_a_settled_call_only_once_even_from_a_stale_snapshot() {
        use crate::session::{reduce_recovery_run, repair_boundary, SessionEventStore};
        let store = sqlite_store();
        let service = InProcessActorSessionService::new(store.clone());
        let session = SessionId::ephemeral("missing-tool-output");
        let key = key();
        let attempt = Uuid::new_v4();
        service
            .emit_batch(&session, vec![request(&key), tracked(&key)], None)
            .await
            .unwrap();
        service
            .commit_tool_execution(&session, admission(&key, attempt))
            .await
            .unwrap();
        service
            .commit_tool_execution(
                &session,
                settlement(
                    &key,
                    attempt,
                    ToolExecutionSettlement::AuthorizationRefusedBeforeEntry,
                ),
            )
            .await
            .unwrap();
        let snapshot = store.load_recovery_events(&session).await.unwrap();
        let reduced = reduce_recovery_run(&snapshot).unwrap();
        let (left, right) = tokio::join!(
            repair_boundary(&*store, &session, &reduced, None),
            repair_boundary(&*store, &session, &reduced, None)
        );
        assert_eq!(left.unwrap().appended + right.unwrap().appended, 1);
        let live = store.load_all_events(&session).await.unwrap();
        assert!(
            matches!(&live.last().unwrap().event, SessionEvent::ToolError { error, .. }
            if error.contains("authorization was refused") && error.contains("deliverable output is unavailable"))
        );
        assert!(crate::session::reduce_run(&live)
            .unwrap()
            .dangling
            .is_empty());
    }

    #[tokio::test]
    async fn sqlite_retired_admission_prevents_an_unadmitted_conclusion_or_reentry() {
        use crate::session::{reduce_recovery_run, repair_boundary, SessionEventStore};
        let store = sqlite_store();
        let service = InProcessActorSessionService::new(store.clone());
        let session = SessionId::ephemeral("retired-admission");
        let key = key();
        let attempt = Uuid::new_v4();
        service
            .emit_batch(&session, vec![request(&key), tracked(&key)], None)
            .await
            .unwrap();
        let stale =
            reduce_recovery_run(&store.load_recovery_events(&session).await.unwrap()).unwrap();
        service
            .commit_tool_execution(&session, admission(&key, attempt))
            .await
            .unwrap();
        assert!(store.retire_record(&session, 3).await.unwrap());
        assert!(repair_boundary(&*store, &session, &stale, None)
            .await
            .is_err());
        assert!(service
            .commit_tool_execution(&session, admission(&key, Uuid::new_v4()))
            .await
            .is_err());
        assert!(service
            .commit_tool_execution(&session, admission(&key, attempt))
            .await
            .is_err());
        assert_eq!(store.load_all_events(&session).await.unwrap().len(), 2);
        let reduced =
            reduce_recovery_run(&store.load_recovery_events(&session).await.unwrap()).unwrap();
        assert_eq!(reduced.dangling[0].execution, ToolExecutionState::Unknown);
        assert_eq!(
            repair_boundary(&*store, &session, &reduced, None)
                .await
                .unwrap()
                .appended,
            1
        );
        assert!(
            matches!(&store.load_all_events(&session).await.unwrap().last().unwrap().event, SessionEvent::ToolError { error, .. } if error.contains("OUTCOME UNKNOWN"))
        );
    }

    #[test]
    fn a_deliverable_answers_only_its_tracked_turn() {
        let first = key();
        let second = key();
        assert_eq!(first.call_id, second.call_id);
        let rows = records(vec![
            request(&first),
            tracked(&first),
            request(&second),
            tracked(&second),
            SessionEvent::ToolError {
                turn_id: first.turn_id,
                call_id: first.call_id,
                error: "done".into(),
                at: 1,
            },
        ]);
        let reduced = crate::session::reduce_run(&rows).unwrap();
        assert_eq!(reduced.dangling.len(), 1);
        assert_eq!(reduced.dangling[0].turn_id, second.turn_id);
    }
}
