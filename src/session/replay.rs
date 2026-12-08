//! Durable replay evidence and the single-use execution interface shared by
//! the session store, recovery coordinator, and tool bridge.

use futures::future::BoxFuture;
use serde_json::Value;

use crate::session::events::{EventSeq, SessionEvent};
use crate::session::store::{ReplayClaim, RetireGeneration, SessionEventStore};
use crate::session::tool_execution::{ReplayAttestation, ToolExecutionKey};
use crate::session::{SessionError, SessionId};
use crate::tools::descriptor::ToolCallIdentity;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ReplayDispatch {
    pub request_seq: EventSeq,
    pub key: ToolExecutionKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryCut {
    pub head: EventSeq,
    pub retirement_generation: RetireGeneration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayCandidate {
    pub dispatch: ReplayDispatch,
    pub cut: RecoveryCut,
    pub attempt_id: uuid::Uuid,
    pub tool_name: String,
    pub input: Value,
    pub identity: ToolCallIdentity,
    pub attestation: ReplayAttestation,
}

pub enum ReplayPrepare {
    Ready(ReplayPermit),
    Refused,
}

pub trait ReplayPreparer: Send + Sync {
    /// Prepare against current authority without entering the handler.
    fn prepare(&self, session: &SessionId, candidate: &ReplayCandidate) -> ReplayPrepare;
}

/// A captured handler may only be entered through its matching reservation.
pub struct ReplayPermit {
    session: SessionId,
    candidate: ReplayCandidate,
    inner: Box<dyn ReplayInvoker>,
}

pub(crate) enum ReplayInvocation {
    Outcome(ReplayOutcome),
    Refused,
}

pub(crate) struct ReplayOutcome {
    event: SessionEvent,
    delivery_is_current: Box<dyn FnOnce() -> bool + Send>,
}

impl ReplayOutcome {
    pub(crate) fn new(
        event: SessionEvent,
        delivery_is_current: impl FnOnce() -> bool + Send + 'static,
    ) -> Self {
        Self {
            event,
            delivery_is_current: Box::new(delivery_is_current),
        }
    }

    pub(crate) fn deliver(self, key: &ToolExecutionKey, authorized: bool) -> SessionEvent {
        if authorized && (self.delivery_is_current)() {
            self.event
        } else {
            delivery_unavailable(key)
        }
    }
}

pub(crate) fn delivery_unavailable(key: &ToolExecutionKey) -> SessionEvent {
    SessionEvent::ToolError {
        turn_id: key.turn_id,
        call_id: key.call_id.clone(),
        error: "Tool outcome delivery is unavailable".into(),
        delivery_unavailable: true,
        at: crate::session::events::now_ms(),
    }
}

impl ReplayPermit {
    pub(crate) fn new(
        session: SessionId,
        candidate: ReplayCandidate,
        inner: Box<dyn ReplayInvoker>,
    ) -> Self {
        Self {
            session,
            candidate,
            inner,
        }
    }

    pub(crate) async fn invoke(
        self,
        store: &dyn SessionEventStore,
        claim: &mut ReplayClaim,
    ) -> Result<ReplayInvocation, SessionError> {
        if !claim.take_invocation(&self.session, &self.candidate)
            || !store.validates_replay_claim(claim).await?
        {
            return Ok(ReplayInvocation::Refused);
        }
        self.inner.invoke(store, claim).await
    }
}

pub(crate) trait ReplayInvoker: Send {
    fn invoke<'a>(
        self: Box<Self>,
        store: &'a dyn SessionEventStore,
        claim: &'a ReplayClaim,
    ) -> BoxFuture<'a, Result<ReplayInvocation, SessionError>>;
}

#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;
    use crate::session::events::{now_ms, Durability, SessionEvent};
    use crate::session::store::{migrate_add_session_events, SqliteEventStore};
    use crate::session::tool_execution::{ToolExecutionAttempt, ToolExecutionInputEvidence};

    pub(crate) async fn replay_store(session: &SessionId) -> SqliteEventStore {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        let store = SqliteEventStore::new(conn);
        let at = now_ms();
        store
            .append(
                session,
                1,
                &SessionEvent::RunStarted {
                    workspace_evidence: None,
                    run_id: "replay-test".into(),
                    at,
                    project_root: None,
                    envelope: None,
                    telecom_provenance: Default::default(),
                },
                at,
            )
            .await
            .unwrap();
        store
    }

    pub(crate) async fn append_candidate(
        store: &SqliteEventStore,
        session: &SessionId,
        key: ToolExecutionKey,
        name: &str,
        input: Value,
        identity: ToolCallIdentity,
    ) -> ReplayCandidate {
        let at = now_ms();
        let seq = store.load_head_seq(session).await.unwrap() + 1;
        store
            .append_batch(
                session,
                seq,
                &[
                    (
                        SessionEvent::ToolCallRequested {
                            turn_id: key.turn_id,
                            call_id: key.call_id.clone(),
                            name: name.into(),
                            input: input.clone(),
                            identity: Some(identity),
                            at,
                        },
                        at,
                    ),
                    (
                        SessionEvent::ToolExecutionTracked {
                            key: key.clone(),
                            parent: None,
                            operation_owner_user_id: None,
                            at,
                        },
                        at,
                    ),
                ],
                None,
                Durability::Barrier,
            )
            .await
            .unwrap();
        store
            .append_tool_execution(
                session,
                &SessionEvent::ToolExecutionAdmitted {
                    key,
                    attempt: ToolExecutionAttempt {
                        attempt_id: uuid::Uuid::new_v4(),
                        target: crate::capability::descriptor::CapabilityId {
                            namespace: crate::capability::backend::TOOL_NAMESPACE.into(),
                            name: name.into(),
                        },
                        input: ToolExecutionInputEvidence::PublicJson(input),
                        owner_generation: Some(1),
                        replay: Some(ReplayAttestation::V1 {
                            fingerprint: identity.replay_contract_fingerprint.unwrap(),
                            owner_user_id: "alice".into(),
                            scope_id: "personal:alice".into(),
                            project_root: None,
                        }),
                    },
                    at,
                },
                at,
            )
            .await
            .unwrap();
        let snapshot = store.load_recovery_events(session).await.unwrap();
        crate::session::reduction::reduce_recovery_run(&snapshot)
            .unwrap()
            .replay_candidates
            .into_iter()
            .find(|c| c.dispatch.request_seq == seq)
            .unwrap()
    }
}
