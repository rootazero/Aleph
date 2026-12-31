//! Durable, session-local evidence of a physical tool invocation.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::capability::descriptor::CapabilityId;
use crate::scope::ScopeAttribution;
use crate::session::events::{EventSeq, SessionEvent, SessionEventRecord, TurnId};
use crate::session::replay::{RecoveryCut, ReplayCandidate, ReplayDispatch};
use crate::session::store::SessionEventStore;
use crate::session::{SessionError, SessionId};
use crate::tools::descriptor::{ReplayContractFingerprint, ReplayPolicy};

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<ReplayAttestation>,
}

/// Authority and implementation observed directly before original entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "version", rename_all = "snake_case")]
pub enum ReplayAttestation {
    V1 {
        fingerprint: ReplayContractFingerprint,
        owner_user_id: String,
        scope_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_root: Option<String>,
    },
    V2 {
        fingerprint: ReplayContractFingerprint,
        owner_user_id: String,
        scope_id: String,
        workspace_evidence: crate::session::events::WorkspaceEvidence,
    },
    #[serde(other)]
    Unsupported,
}

/// Observed settlement of an attempt. Failure and cancellation carry no claim
/// about external effects. The refusal is recorded only before handler entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolExecutionSettlement {
    Succeeded,
    Failed,
    /// A canonical, audited read failed without a mutable operation.
    ReadOnlyFailed,
    AuthorizationRefusedBeforeEntry,
    Cancelled,
    OutcomeUnknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolExecutionCommit {
    /// Another invocation of this operation still lacks reliable evidence.
    ReplayBlocked,
    Committed,
    /// The fact was present before this write. This grants no handler entry.
    AlreadyRecorded,
    /// This command verified its own exact row after an uncertain commit.
    Reconciled,
}

/// Evidence available to the recovery fold for an unanswered request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolExecutionState {
    Legacy,
    Unadmitted,
    Unknown,
    Settled(ToolExecutionSettlement),
}

/// Server-side diagnostics must supply an already authenticated principal.
/// Unbound operations are only visible to the server itself.
#[derive(Debug, Clone, Copy)]
pub enum ToolOperationReader<'a> {
    VerifiedUser(&'a str),
    Server,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ToolOperationStatus {
    pub execution: ToolExecutionState,
    pub delivery_recorded: bool,
}

/// Read an isolated operation without materializing a chat turn or returning
/// input and output payloads. Missing and inaccessible operations read alike.
pub async fn read_operation_status(
    store: &dyn SessionEventStore,
    session: &SessionId,
    reader: ToolOperationReader<'_>,
) -> Result<Option<ToolOperationStatus>, SessionError> {
    if !session.is_tool_operation() {
        return Ok(None);
    }
    let snapshot = store.load_recovery_events(session).await?;
    let mut roots = snapshot.events.iter().filter_map(|row| match &row.event {
        SessionEvent::ToolExecutionTracked {
            key,
            parent: None,
            operation_owner_user_id,
            ..
        } => Some((key, operation_owner_user_id.as_deref())),
        _ => None,
    });
    let Some((key, owner)) = roots.next() else {
        return Ok(None);
    };
    if roots.next().is_some()
        || matches!(reader, ToolOperationReader::VerifiedUser(user) if user.is_empty() || owner != Some(user))
    {
        return Ok(None);
    }
    let mut evidence = ToolExecutionEvidence::default();
    let identity = (key.turn_id, key.call_id.as_str());
    for row in &snapshot.events {
        if call_key(&row.event) == Some(identity) {
            evidence.observe(row.seq, &row.event);
        }
    }
    Ok(Some(ToolOperationStatus {
        execution: evidence.recovery_state(
            snapshot
                .retired_tool_executions
                .contains(identity.0, identity.1),
        ),
        delivery_recorded: evidence.delivered(),
    }))
}

pub(crate) fn call_key(event: &SessionEvent) -> Option<(TurnId, &str)> {
    match event {
        SessionEvent::ToolCallRequested {
            turn_id, call_id, ..
        }
        | SessionEvent::ToolCallEffectiveInput {
            turn_id, call_id, ..
        }
        | SessionEvent::ToolCallApproved {
            turn_id, call_id, ..
        }
        | SessionEvent::ToolCallDenied {
            turn_id, call_id, ..
        }
        | SessionEvent::ToolCallParked {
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
    request: Option<(EventSeq, &'a SessionEvent)>,
    tracked: bool,
    tracked_root: Option<&'a ToolExecutionKey>,
    protocol: bool,
    conflicted: bool,
    legacy_effective_input: bool,
    parked: bool,
    denied: bool,
    delivered: bool,
    delivery_available: bool,
    attempt: Option<(&'a ToolExecutionAttempt, Option<ToolExecutionSettlement>)>,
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

    pub(crate) fn active_attempt(&self) -> Option<Uuid> {
        self.check_tracking().ok()?;
        match self.attempt {
            Some((attempt, None)) if !self.delivered => Some(attempt.attempt_id),
            _ => None,
        }
    }

    pub(crate) fn request(&self) -> Option<EventSeq> {
        self.request.map(|(seq, _)| seq)
    }

    pub(crate) fn replay_candidate(
        &self,
        cut: RecoveryCut,
        retired: bool,
    ) -> Option<ReplayCandidate> {
        if retired
            || self.conflicted
            || self.legacy_effective_input
            || self.delivered
            || self.parked
            || self.denied
        {
            return None;
        }
        let key = self.tracked_root?;
        let (
            request_seq,
            SessionEvent::ToolCallRequested {
                name,
                input: requested_input,
                identity: Some(identity),
                ..
            },
        ) = self.request?
        else {
            return None;
        };
        let (attempt, None) = self.attempt? else {
            return None;
        };
        let ToolExecutionInputEvidence::PublicJson(input) = &attempt.input else {
            return None;
        };
        let attestation = attempt.replay.as_ref()?;
        let (fingerprint, owner_user_id, scope_id) = match attestation {
            ReplayAttestation::V1 {
                fingerprint,
                owner_user_id,
                scope_id,
                project_root,
            } => {
                crate::session::events::WorkspaceEvidence::legacy(project_root.as_deref())
                    .verified_path()
                    .ok()?;
                (fingerprint, owner_user_id, scope_id)
            }
            ReplayAttestation::V2 {
                fingerprint,
                owner_user_id,
                scope_id,
                workspace_evidence,
            } => {
                workspace_evidence.verified_path().ok()?;
                (fingerprint, owner_user_id, scope_id)
            }
            ReplayAttestation::Unsupported => return None,
        };
        if requested_input != input
            || identity.schema_version != crate::tools::descriptor::SCHEMA_VERSION
            || identity.replay_policy != ReplayPolicy::Safe
            || identity.replay_contract_fingerprint != Some(*fingerprint)
            || attempt.target.namespace != crate::capability::backend::TOOL_NAMESPACE
            || attempt.target.name != *name
            || attempt.owner_generation.is_none()
            || owner_user_id.is_empty()
            || ScopeAttribution::from_persisted(Some(owner_user_id), Some(scope_id)).is_none()
        {
            return None;
        }
        Some(ReplayCandidate {
            dispatch: ReplayDispatch {
                request_seq,
                key: key.clone(),
            },
            cut,
            attempt_id: attempt.attempt_id,
            tool_name: name.clone(),
            input: input.clone(),
            identity: *identity,
            attestation: attestation.clone(),
        })
    }

    /// Bind the recorded request to the admitted root, independently of replay eligibility.
    pub(crate) fn matches_root_target(&self, name: &str) -> bool {
        self.tracked_root.is_some()
            && !self.parked
            && !self.denied
            && self.attempt.is_some_and(|(attempt, _)| {
                attempt.target.namespace == crate::capability::backend::TOOL_NAMESPACE
                    && attempt.target.name == name
                    && attempt.owner_generation.is_some()
            })
    }

    pub(crate) fn delivered(&self) -> bool {
        self.delivered
    }

    pub(crate) fn delivery_available(&self) -> bool {
        self.delivery_available
    }

    pub(crate) fn observe(&mut self, seq: EventSeq, event: &'a SessionEvent) {
        match event {
            SessionEvent::ToolCallRequested { .. } => {
                if self.request.replace((seq, event)).is_some() {
                    self.conflicted = true;
                }
            }
            SessionEvent::ToolExecutionTracked {
                key,
                parent,
                operation_owner_user_id,
                ..
            } => {
                self.protocol = true;
                if self.tracked
                    || self
                        .request()
                        .is_none_or(|request| request.checked_add(1) != Some(seq))
                    || parent.as_ref() == Some(key)
                {
                    self.conflicted = true;
                }
                self.tracked = true;
                if parent.is_none() && operation_owner_user_id.is_none() {
                    self.tracked_root = Some(key);
                }
            }
            SessionEvent::ToolExecutionAdmitted { attempt, .. } => {
                self.protocol = true;
                if self.check_admission(attempt) == Ok(false) {
                    self.attempt = Some((attempt, None));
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
                        if let Some((_, observed)) = &mut self.attempt {
                            *observed = Some(*settlement);
                        }
                    }
                    Ok(true) => {}
                    Err(_) => self.conflicted = true,
                }
            }
            SessionEvent::ToolCallEffectiveInput { .. } => self.legacy_effective_input = true,
            SessionEvent::ToolCallParked { .. } => self.parked = true,
            SessionEvent::ToolCallApproved { .. } => self.parked = false,
            SessionEvent::ToolCallDenied { .. } => self.denied = true,
            SessionEvent::ToolResult { .. } | SessionEvent::ToolError { .. } => {
                self.delivered = true;
                self.delivery_available |= !matches!(
                    event,
                    SessionEvent::ToolError {
                        delivery_unavailable: true,
                        ..
                    }
                );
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
            match self.attempt {
                None => ToolExecutionState::Unadmitted,
                Some((_, None)) => ToolExecutionState::Unknown,
                Some((_, Some(settlement))) => ToolExecutionState::Settled(settlement),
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
        if let Some((existing, _)) = self.attempt {
            return if existing == attempt {
                Ok(true)
            } else if existing.attempt_id == attempt.attempt_id {
                Err("attempt metadata disagrees with durable admission")
            } else {
                Err("the call already admitted an attempt")
            };
        }
        if self.delivered {
            return Err("the call already has a delivery");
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
            .attempt
            .filter(|(attempt, _)| attempt.attempt_id == attempt_id)
        {
            Some((_, Some(existing))) if existing == settlement => Ok(true),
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
            operation_owner_user_id: None,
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
                replay: None,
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

    #[tokio::test]
    async fn new_identity_cannot_replay_an_unresolved_effect_after_reopen() {
        let db = tempfile::NamedTempFile::new().unwrap();
        let session = SessionId::ephemeral("pending-effect");
        for retry in [false, true] {
            let conn = rusqlite::Connection::open(db.path()).unwrap();
            migrate_add_session_events(&conn).unwrap();
            let service = InProcessActorSessionService::new(Arc::new(SqliteEventStore::new(conn)));
            let call = key();
            service
                .emit_batch(&session, vec![request(&call), tracked(&call)], None)
                .await
                .unwrap();
            let id = Uuid::new_v4();
            let result = service
                .commit_tool_execution(&session, admission(&call, id))
                .await
                .unwrap();
            if retry {
                assert_eq!(result, ToolExecutionCommit::ReplayBlocked);
            } else {
                assert_eq!(result, ToolExecutionCommit::Committed);
                service
                    .commit_tool_execution(
                        &session,
                        settlement(&call, id, ToolExecutionSettlement::OutcomeUnknown),
                    )
                    .await
                    .unwrap();
            }
        }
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
        assert!(
            second
                .commit_tool_execution(&session, admission(&key, Uuid::new_v4()))
                .await
                .is_err(),
            "delivery lag must not grant a second owner"
        );
        let rows = first.get_events(&session, None, None).await.unwrap();
        assert_eq!(rows.len(), 4);
    }

    fn sqlite_store() -> Arc<SqliteEventStore> {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        Arc::new(SqliteEventStore::new(conn))
    }

    #[tokio::test]
    async fn standalone_status_is_private_and_derived_from_durable_evidence() {
        let store = sqlite_store();
        let session = SessionId::tool_operation();
        let call = key();
        let marker = SessionEvent::ToolExecutionTracked {
            key: call.clone(),
            parent: None,
            operation_owner_user_id: Some("alice".into()),
            at: 1,
        };
        store
            .append_batch(
                &session,
                1,
                &[(request(&call), 1), (marker, 1)],
                None,
                Durability::Barrier,
            )
            .await
            .unwrap();
        let attempt = Uuid::new_v4();
        store
            .append_tool_execution(&session, &admission(&call, attempt), 2)
            .await
            .unwrap();
        assert_eq!(
            read_operation_status(&*store, &session, ToolOperationReader::VerifiedUser("bob"))
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            read_operation_status(
                &*store,
                &session,
                ToolOperationReader::VerifiedUser("alice")
            )
            .await
            .unwrap(),
            Some(ToolOperationStatus {
                execution: ToolExecutionState::Unknown,
                delivery_recorded: false,
            })
        );
        store
            .append_tool_execution(
                &session,
                &settlement(&call, attempt, ToolExecutionSettlement::Succeeded),
                3,
            )
            .await
            .unwrap();
        assert_eq!(
            read_operation_status(&*store, &session, ToolOperationReader::Server)
                .await
                .unwrap(),
            Some(ToolOperationStatus {
                execution: ToolExecutionState::Settled(ToolExecutionSettlement::Succeeded),
                delivery_recorded: false,
            })
        );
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
                delivery_unavailable: false,
                at: 1,
            },
        ]);
        let reduced = crate::session::reduce_run(&rows).unwrap();
        assert_eq!(reduced.dangling.len(), 1);
        assert_eq!(reduced.dangling[0].turn_id, second.turn_id);
    }
}

#[cfg(test)]
mod workspace_attestation_tests {
    use super::*;
    use crate::session::events::WorkspaceEvidence;
    use crate::session::replay::fixtures::{append_candidate, replay_store};
    use crate::tools::descriptor::{ToolCallIdentity, SCHEMA_VERSION};

    #[tokio::test]
    async fn workspace_evidence_attestation_matrix_controls_replay_candidates() {
        let sid = SessionId::main("workspace-attestation");
        let store = replay_store(&sid).await;
        let fingerprint =
            ReplayContractFingerprint::parse(&format!("v1:{}", "b".repeat(64))).unwrap();
        append_candidate(
            &store,
            &sid,
            ToolExecutionKey {
                turn_id: TurnId::new_v4(),
                call_id: "workspace".into(),
            },
            "memory_runtime_status",
            serde_json::json!({}),
            ToolCallIdentity {
                schema_version: SCHEMA_VERSION,
                revision: 1,
                replay_policy: ReplayPolicy::Safe,
                replay_contract_fingerprint: Some(fingerprint),
            },
        )
        .await;
        for (attestation, expected) in [
            (
                ReplayAttestation::V1 {
                    fingerprint,
                    owner_user_id: "alice".into(),
                    scope_id: "personal:alice".into(),
                    project_root: None,
                },
                1,
            ),
            (
                ReplayAttestation::V1 {
                    fingerprint,
                    owner_user_id: "alice".into(),
                    scope_id: "personal:alice".into(),
                    project_root: Some("ordinary".into()),
                },
                1,
            ),
            (
                ReplayAttestation::V1 {
                    fingerprint,
                    owner_user_id: "alice".into(),
                    scope_id: "personal:alice".into(),
                    project_root: Some("legacy-\u{fffd}".into()),
                },
                0,
            ),
            (
                ReplayAttestation::V2 {
                    fingerprint,
                    owner_user_id: "alice".into(),
                    scope_id: "personal:alice".into(),
                    workspace_evidence: WorkspaceEvidence::NoWorkspace,
                },
                1,
            ),
            (
                ReplayAttestation::V2 {
                    fingerprint,
                    owner_user_id: "alice".into(),
                    scope_id: "personal:alice".into(),
                    workspace_evidence: WorkspaceEvidence::Verified {
                        path: "literal-\u{fffd}".into(),
                    },
                },
                1,
            ),
            (
                ReplayAttestation::V2 {
                    fingerprint,
                    owner_user_id: "alice".into(),
                    scope_id: "personal:alice".into(),
                    workspace_evidence: WorkspaceEvidence::Unverified,
                },
                0,
            ),
            (
                serde_json::from_value(serde_json::json!({"version":"future"})).unwrap(),
                0,
            ),
        ] {
            let mut snapshot = store.load_recovery_events(&sid).await.unwrap();
            for record in &mut snapshot.events {
                if let SessionEvent::ToolExecutionAdmitted { attempt, .. } = &mut record.event {
                    attempt.replay = Some(attestation.clone());
                }
            }
            assert_eq!(
                crate::session::reduction::reduce_recovery_run(&snapshot)
                    .unwrap()
                    .replay_candidates
                    .len(),
                expected,
                "{attestation:?}"
            );
        }
    }
}
