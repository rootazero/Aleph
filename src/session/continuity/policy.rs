//! Pure recovery policy. Native schedulers own all evidence and execution.
pub use crate::config::types::resume::{RecoveryKind, ResumeMode};
use crate::ResumeConfig;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Readiness {
    pub history_complete: bool,
    pub authority_complete: bool,
    /// Replay compatibility only. Never grants execution, a lease or a budget.
    pub protocol_ready: bool,
}

pub struct RecoveryInput {
    pub kind: RecoveryKind,
    pub parent_mode: Option<ResumeMode>,
    pub parent_paused: bool,
    pub readiness: Readiness,
    pub authorized: bool,
    pub capability_generation_current: bool,
    pub lease_valid: bool,
    pub disposition: Disposition,
    pub age_secs: u64,
    pub attempts: u32,
    pub manual: bool,
    pub paused: bool,
    pub budget_available: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    Safe,
    NeedsVerification,
    Stopped,
    Abandoned,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Observe,
    Verify,
    Continue,
    Hold(HoldReason),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldReason {
    Unauthorized,
    Paused,
    Stopped,
    Abandoned,
    LeaseExpired,
    BudgetExhausted,
    ParentPaused,
    CapabilityUnavailable,
    Incomplete,
    ProtocolUnavailable,
    TooOld,
    AttemptLimit,
    Unverified,
    ModelUnavailable,
    SeedConfirmationRequired,
}
impl HoldReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
            Self::Abandoned => "abandoned",
            Self::LeaseExpired => "lease_expired",
            Self::BudgetExhausted => "budget_exhausted",
            Self::ParentPaused => "parent_paused",
            Self::CapabilityUnavailable => "capability_unavailable",
            Self::Incomplete => "incomplete",
            Self::ProtocolUnavailable => "protocol_unavailable",
            Self::TooOld => "too_old",
            Self::AttemptLimit => "attempt_limit",
            Self::Unverified => "unverified",
            Self::SeedConfirmationRequired => "seed_confirmation_required",
            Self::ModelUnavailable => "model_unavailable",
        }
    }
}

pub fn decide(config: &ResumeConfig, input: &RecoveryInput) -> Decision {
    use Decision::*;
    use HoldReason::*;
    if let Some(stop) = native_stop(input) {
        return stop;
    }
    let mode = config.mode(input.kind);
    let mode = input.parent_mode.map_or(mode, |parent| parent.min(mode));
    if let Some(stop) = automatic_stop(config, mode, input.manual, input.age_secs, input.attempts) {
        return stop;
    }
    match input.disposition {
        Disposition::Safe => Continue,
        Disposition::NeedsVerification if mode == ResumeMode::Automatic => Verify,
        _ => Hold(Unverified),
    }
}

/// Shared with chat while its native authority and boundary checks own admission.
pub(crate) fn automatic_stop(
    config: &ResumeConfig,
    mode: ResumeMode,
    manual: bool,
    age_secs: u64,
    attempts: u32,
) -> Option<Decision> {
    if manual {
        return None;
    }
    if !config.enabled || mode == ResumeMode::Wait {
        return Some(Decision::Observe);
    }
    if age_secs >= config.max_age_secs {
        return Some(Decision::Hold(HoldReason::TooOld));
    }
    if attempts >= config.max_attempts {
        return Some(Decision::Hold(HoldReason::AttemptLimit));
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectEvidence {
    Confirmed,
    ProvenAbsent,
    ValidIdempotency,
    Queryable,
    Missing,
    Conflict,
}

/// Observe records a fact only. Continue still requires a fresh authorized permit.
pub fn effect_decision(
    state: crate::session::ToolExecutionState,
    evidence: &EffectEvidence,
    mode: ResumeMode,
) -> Decision {
    use crate::session::{ToolExecutionSettlement as Settlement, ToolExecutionState as State};
    use EffectEvidence::*;
    let hold = Decision::Hold(HoldReason::Unverified);
    match (state, evidence) {
        (State::Legacy, _) | (_, Conflict) => hold,
        (State::Settled(Settlement::Succeeded), ProvenAbsent) => hold,
        (State::Settled(Settlement::Succeeded), _) | (_, Confirmed) => Decision::Observe,
        (
            State::Unadmitted | State::Settled(Settlement::AuthorizationRefusedBeforeEntry),
            Missing,
        ) => Decision::Observe,
        (_, Queryable) if mode == ResumeMode::Automatic => Decision::Verify,
        (_, ProvenAbsent | ValidIdempotency) if mode != ResumeMode::Wait => Decision::Continue,
        _ => hold,
    }
}

/// Identifies the native owner only. A dispatch still requires `decide` and its source transaction.
pub fn owner_for(input: &RecoveryInput) -> Option<RecoveryKind> {
    (native_stop(input).is_none() && input.disposition == Disposition::Safe).then_some(input.kind)
}

fn native_stop(input: &RecoveryInput) -> Option<Decision> {
    use Decision::*;
    use HoldReason::*;
    if input.kind == RecoveryKind::Unknown {
        return Some(Observe);
    }
    if !input.authorized {
        return Some(Hold(Unauthorized));
    }
    if !input.capability_generation_current {
        return Some(Hold(CapabilityUnavailable));
    }
    if !input.lease_valid {
        return Some(Hold(LeaseExpired));
    }
    if input.paused {
        return Some(Hold(Paused));
    }
    if !input.budget_available {
        return Some(Hold(BudgetExhausted));
    }
    if input.parent_paused {
        return Some(Hold(ParentPaused));
    }
    match input.disposition {
        Disposition::Stopped => return Some(Hold(Stopped)),
        Disposition::Abandoned => return Some(Hold(Abandoned)),
        Disposition::Safe | Disposition::NeedsVerification => {}
    }
    if !input.readiness.history_complete || !input.readiness.authority_complete {
        return Some(Hold(Incomplete));
    }
    if !input.readiness.protocol_ready {
        return Some(Hold(ProtocolUnavailable));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_current_native_owner_can_claim_safe_work() {
        use RecoveryKind::*;
        for kind in [Chat, Child, Task, Team, Workflow, Swarm, Wakeup, Tool] {
            let mut input = RecoveryInput {
                kind,
                parent_mode: None,
                parent_paused: false,
                readiness: Readiness {
                    history_complete: true,
                    authority_complete: true,
                    protocol_ready: true,
                },
                authorized: true,
                capability_generation_current: true,
                lease_valid: true,
                disposition: Disposition::Safe,
                age_secs: 0,
                attempts: 0,
                manual: false,
                paused: false,
                budget_available: true,
            };
            assert_eq!(owner_for(&input), Some(kind));
            input.parent_paused = true;
            assert_eq!(owner_for(&input), None);
            input.parent_paused = false;
            input.capability_generation_current = false;
            assert_eq!(owner_for(&input), None);
            input.capability_generation_current = true;
            input.lease_valid = false;
            assert_eq!(owner_for(&input), None);
            input.lease_valid = true;
            input.budget_available = false;
            assert_eq!(owner_for(&input), None);
            input.budget_available = true;
            input.disposition = Disposition::NeedsVerification;
            assert_eq!(owner_for(&input), None);
            input.kind = Unknown;
            input.disposition = Disposition::Safe;
            assert_eq!(owner_for(&input), None);
        }
    }
}
