//! Core-only authorization facts. No tool or transport deserializes these types.
pub(crate) mod coordinator;
pub(crate) mod recovery;

use crate::config::types::policies::PanelIngress;
pub(crate) use crate::gateway::execution_engine::shell_authority::LiveGrant;
use crate::gateway::execution_engine::shell_authority::VerifiedOrigin;
use aleph_desktop::shell_auth::NativeStatus;

#[derive(Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) enum Resource {
    Install(String),
    Login { service: String, account: String },
    Unlock(String),
    Ssh { host: String, account: String },
    ShellAccess(String),
    Probe(String),
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct RefusalKey {
    pub root: String,
    pub requester: String,
    pub device: [u8; 32],
    pub resource: Resource,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Consent {
    Pending,
    Approved,
    Delegated,
    Refused,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Policy {
    Deny,
    Ordinary,
    RequireConsent,
    DelegableProbe,
}

#[derive(Clone)]
pub(crate) struct AuthorizationIntent {
    pub id: String,
    pub tenant: String,
    pub session: String,
    pub step: String,
    pub call: String,
    pub tool: String,
    pub ingress: PanelIngress,
    pub operator: String,
    pub purpose: String,
    pub scope: String,
    pub target_digest: [u8; 32],
    pub key: RefusalKey,
    pub refused_key: Option<RefusalKey>,
    pub policy: Policy,
    pub available: bool,
    pub requester_choice: Consent,
    pub operator_choice: Consent,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Denied,
    Execute,
    AwaitingConsent,
    Delegated,
    Unavailable,
}

impl AuthorizationIntent {
    fn matches_origin(&self, origin: &VerifiedOrigin) -> bool {
        origin.matches(
            &self.key.requester,
            &self.session,
            self.ingress,
            &self.key.device,
            &self.operator,
        )
    }

    /// Only the original card handler may start a fresh review. No approval carries over.
    pub(crate) fn reapply_from_card(&self, card_id: &str, origin: &VerifiedOrigin) -> Option<Self> {
        if card_id != self.id
            || !self.matches_origin(origin)
            || self.refused_key.as_ref() != Some(&self.key)
        {
            return None;
        }
        Some(Self {
            id: uuid::Uuid::new_v4().to_string(),
            refused_key: None,
            requester_choice: Consent::Pending,
            operator_choice: Consent::Pending,
            ..self.clone()
        })
    }
}

pub(crate) fn prepare(intent: &AuthorizationIntent, origin: &VerifiedOrigin) -> Decision {
    use Consent::*;
    let choices = [intent.requester_choice, intent.operator_choice];
    if !intent.matches_origin(origin)
        || intent.policy == Policy::Deny
        || intent.refused_key.as_ref() == Some(&intent.key)
        || choices.contains(&Refused)
    {
        return Decision::Denied;
    }
    if !intent.available {
        return Decision::Unavailable;
    }
    let delegated = choices.contains(&Delegated);
    if delegated
        && !(matches!(intent.key.resource, Resource::Install(_))
            || (matches!(intent.key.resource, Resource::Probe(_))
                && intent.policy == Policy::DelegableProbe))
    {
        return Decision::Denied;
    }
    if matches!(intent.key.resource, Resource::Probe(_)) && intent.policy == Policy::Ordinary {
        return Decision::Execute;
    }
    let same_actor = intent.key.requester == intent.operator;
    if choices.contains(&Pending) && (!same_actor || choices == [Pending; 2]) {
        Decision::AwaitingConsent
    } else if delegated {
        Decision::Delegated
    } else {
        Decision::Execute
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SubmissionPhase {
    NotSubmitted,
    SubmissionRecorded,
    Observed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Observation {
    Verified,
    NotExecuted,
    Unknown,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Event {
    OperatorReady,
    Submitted,
    Refused(Observation),
    Cancel,
    Timeout,
    Disconnected,
    Observed(Observation),
}

#[derive(Clone)]
pub(crate) struct AuthorizationAttempt {
    pub intent_id: String,
    pub id: String,
    pub revision: u64,
    pub binding_generation: u64,
    pub phase: SubmissionPhase,
    pub status: NativeStatus,
    pub refused: bool,
    pub cancelled: bool,
}

impl AuthorizationAttempt {
    pub(crate) fn can_resume(&self) -> bool {
        self.phase == SubmissionPhase::Observed
            && self.status == NativeStatus::Verified
            && !self.cancelled
            && !self.refused
    }
}

pub(crate) struct AuthorizationView {
    pub id: String,
    pub revision: u64,
    pub status: NativeStatus,
    pub device: [u8; 32],
    pub ingress: PanelIngress,
    pub impact: String,
    pub remaining_ms: u64,
    pub can_decide: bool,
}

#[derive(Debug)]
pub(crate) struct TransitionError;

pub(crate) fn transition(
    attempt: &AuthorizationAttempt,
    event: Event,
) -> Result<AuthorizationAttempt, TransitionError> {
    use Event::*;
    use NativeStatus::*;
    use SubmissionPhase::{NotSubmitted, SubmissionRecorded};
    let mut next = attempt.clone();
    next.revision = next.revision.checked_add(1).ok_or(TransitionError)?;
    next.status = match (attempt.phase, attempt.status, event) {
        (NotSubmitted, NeedsOperator | AwaitingConsent, _)
            if attempt.refused || attempt.cancelled =>
        {
            return Err(TransitionError)
        }
        (NotSubmitted, NeedsOperator, OperatorReady) => AwaitingConsent,
        (NotSubmitted, AwaitingConsent, Submitted) => {
            next.phase = SubmissionRecorded;
            Verifying
        }
        (
            NotSubmitted,
            NeedsOperator | AwaitingConsent | Unavailable | Denied,
            Refused(Observation::NotExecuted | Observation::Unknown),
        ) if !attempt.refused && (attempt.status != Denied || attempt.cancelled) => {
            next.refused = true;
            Denied
        }
        (NotSubmitted, NeedsOperator | AwaitingConsent, Cancel) => {
            next.cancelled = true;
            Denied
        }
        (NotSubmitted, NeedsOperator | AwaitingConsent, Timeout | Disconnected) => Unavailable,
        (SubmissionRecorded, Verifying, Timeout | Disconnected) => Unknown,
        (SubmissionRecorded, Verifying | Unknown, Cancel) if !attempt.cancelled => {
            next.cancelled = true;
            Unknown
        }
        (SubmissionRecorded, Verifying | Unknown, Observed(observation) | Refused(observation)) => {
            if matches!(event, Refused(_)) {
                next.refused = true;
            }
            if observation != Observation::Unknown {
                next.phase = SubmissionPhase::Observed;
            }
            match observation {
                Observation::Unknown
                    if attempt.status == Unknown && attempt.refused == next.refused =>
                {
                    return Err(TransitionError)
                }
                Observation::Unknown => Unknown,
                Observation::Verified => Verified,
                Observation::NotExecuted if next.refused || next.cancelled => Denied,
                Observation::NotExecuted => Unavailable,
            }
        }
        // Contradictory definitive receipts stay disputed even if one is repeated.
        (
            SubmissionPhase::Observed,
            Verified | Unavailable | Denied | Unknown,
            Refused(observation) | Observed(observation),
        ) => {
            next.refused |= matches!(event, Refused(_));
            match (attempt.status, observation) {
                (Verified, Observation::NotExecuted)
                | (Unavailable | Denied, Observation::Verified)
                | (Unknown, Observation::Verified | Observation::NotExecuted) => Unknown,
                _ if next.refused == attempt.refused => return Err(TransitionError),
                (Verified, _) => Verified,
                (Unknown, _) => Unknown,
                _ => Denied,
            }
        }
        _ => return Err(TransitionError),
    };
    Ok(next)
}

#[cfg(test)]
mod tests;
