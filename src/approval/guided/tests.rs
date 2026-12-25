use super::*;

fn intent() -> AuthorizationIntent {
    AuthorizationIntent {
        id: "intent".into(),
        tenant: "tenant".into(),
        session: "session".into(),
        step: "step".into(),
        call: "call".into(),
        tool: "bash".into(),
        ingress: PanelIngress::DesktopIpc,
        operator: "operator".into(),
        purpose: "install".into(),
        scope: "package".into(),
        target_digest: [2; 32],
        key: RefusalKey {
            root: "root".into(),
            requester: "alice".into(),
            device: [1; 32],
            resource: Resource::Install("git".into()),
        },
        refused_key: None,
        policy: Policy::RequireConsent,
        available: true,
        requester_choice: Consent::Pending,
        operator_choice: Consent::Pending,
    }
}

fn attempt() -> AuthorizationAttempt {
    AuthorizationAttempt {
        intent_id: "intent".into(),
        id: "attempt".into(),
        revision: 0,
        binding_generation: 1,
        phase: SubmissionPhase::NotSubmitted,
        status: NativeStatus::AwaitingConsent,
        refused: false,
        cancelled: false,
    }
}

#[test]
fn guided_refusal_survives_replan() {
    let mut i = intent();
    i.refused_key = Some(i.key.clone());
    i.tool = "automation".into();
    i.call = "replacement".into();
    i.step = "replan".into();
    i.ingress = PanelIngress::GatewayPanel;
    i.target_digest = [3; 32]; // Different source and version of the same package.
    i.requester_choice = Consent::Delegated;
    i.operator_choice = Consent::Delegated;
    let next = prepare(&i, &VerifiedOrigin::fixture(i.ingress));
    assert_eq!(next, Decision::Denied);
}

#[test]
fn guided_ssh_requires_both_humans() {
    let mut i = intent();
    i.key.resource = Resource::Ssh {
        host: "127.0.0.1".into(),
        account: "fixture".into(),
    };
    let origin = VerifiedOrigin::fixture(i.ingress);
    assert_eq!(prepare(&i, &origin), Decision::AwaitingConsent);
    for (requester, operator) in [
        (Consent::Approved, Consent::Delegated),
        (Consent::Delegated, Consent::Approved),
    ] {
        i.requester_choice = requester;
        i.operator_choice = operator;
        assert_eq!(prepare(&i, &origin), Decision::Denied);
    }
}

#[test]
fn guided_dual_role_decisions() {
    use Consent::*;
    let mut i = intent();
    let origin = VerifiedOrigin::fixture(i.ingress);
    for a in [Pending, Approved, Delegated, Refused] {
        for b in [Pending, Approved, Delegated, Refused] {
            i.requester_choice = a;
            i.operator_choice = b;
            let expected = match (a, b) {
                (Refused, _) | (_, Refused) => Decision::Denied,
                (Pending, _) | (_, Pending) => Decision::AwaitingConsent,
                (Delegated, _) | (_, Delegated) => Decision::Delegated,
                _ => Decision::Execute,
            };
            assert_eq!(prepare(&i, &origin), expected);
        }
    }
    i.operator = "alice".into();
    let origin = VerifiedOrigin::same_actor_fixture(i.ingress);
    i.requester_choice = Approved;
    i.operator_choice = Pending;
    assert_eq!(prepare(&i, &origin), Decision::Execute);
    i.requester_choice = Delegated;
    i.key.resource = Resource::Unlock("vault".into());
    assert_eq!(prepare(&i, &origin), Decision::Denied);
}

#[test]
fn guided_refusal_and_uncertain_effect() {
    let submitted = transition(&attempt(), Event::Submitted).unwrap();
    let lost = transition(&submitted, Event::Disconnected).unwrap();
    let next = transition(&lost, Event::Refused(Observation::Unknown)).unwrap();
    assert!(next.refused && next.status == NativeStatus::Unknown);
    assert!(!transition(&next, Event::Observed(Observation::Verified))
        .unwrap()
        .can_resume());
    let denied = transition(&next, Event::Observed(Observation::NotExecuted)).unwrap();
    assert_eq!(denied.status, NativeStatus::Denied);
    assert_eq!(
        transition(&submitted, Event::Refused(Observation::NotExecuted))
            .unwrap()
            .status,
        NativeStatus::Denied
    );
}

#[test]
fn guided_illegal_edges_and_cancellation() {
    use Event::*;
    let a = attempt();
    let submitted = transition(&a, Submitted).unwrap();
    let verified = transition(&submitted, Observed(Observation::Verified)).unwrap();
    assert!(verified.can_resume());
    let cancelled = transition(&submitted, Cancel).unwrap();
    assert!(!transition(&cancelled, Observed(Observation::Verified))
        .unwrap()
        .can_resume());
    for e in [
        Submitted,
        OperatorReady,
        Cancel,
        Timeout,
        Disconnected,
        Observed(Observation::Verified),
    ] {
        assert!(transition(&verified, e).is_err());
    }
    for state in [
        submitted,
        cancelled,
        transition(&a, Cancel).unwrap(),
        transition(&a, Timeout).unwrap(),
    ] {
        assert!(transition(&state, Submitted).is_err());
    }
    assert!(transition(&a, Observed(Observation::Verified)).is_err());
    assert_eq!(
        transition(&a, Refused(Observation::NotExecuted))
            .unwrap()
            .status,
        NativeStatus::Denied
    );
}

#[test]
fn guided_card_reapplication_requires_original_authenticated_requester() {
    let mut i = intent();
    let origin = VerifiedOrigin::fixture(i.ingress);
    i.refused_key = Some(i.key.clone());
    i.operator_choice = Consent::Approved;
    assert!(i.reapply_from_card("unrelated", &origin).is_none());
    let renewed = i.reapply_from_card(&i.id, &origin).unwrap();
    assert_ne!(renewed.id, i.id);
    assert_eq!(prepare(&renewed, &origin), Decision::AwaitingConsent);
    i.key.requester = "another".into();
    i.refused_key = Some(i.key.clone());
    assert!(i.reapply_from_card(&i.id, &origin).is_none());
}

#[test]
fn guided_policy_and_binding_precede_consent() {
    let mut i = intent();
    let origin = VerifiedOrigin::fixture(i.ingress);
    i.key.resource = Resource::Probe("version".into());
    i.policy = Policy::Ordinary;
    assert_eq!(prepare(&i, &origin), Decision::Execute);
    i.available = false;
    assert_eq!(prepare(&i, &origin), Decision::Unavailable);
    i.policy = Policy::Deny;
    assert_eq!(prepare(&i, &origin), Decision::Denied);
    i.available = true;
    i.policy = Policy::Ordinary;
    i.key.device = [4; 32];
    assert_eq!(prepare(&i, &origin), Decision::Denied);
}

#[test]
fn guided_live_grant_is_move_only_and_not_serializable() {
    // A second applicable impl makes type inference fail at compile time.
    macro_rules! assert_not_impl {
        ($bound:path) => {{
            trait Ambiguous<A> {
                fn check() {}
            }
            impl<T> Ambiguous<()> for T {}
            impl<T: $bound> Ambiguous<u8> for T {}
            let _ = <LiveGrant as Ambiguous<_>>::check;
        }};
    }
    assert_not_impl!(Clone);
    assert_not_impl!(serde::Serialize);
}

#[test]
fn guided_public_state_and_submission_phase_matrix() {
    use Event::*;
    use NativeStatus::*;
    use SubmissionPhase::{NotSubmitted, SubmissionRecorded};
    let events = [
        OperatorReady,
        Submitted,
        Cancel,
        Timeout,
        Disconnected,
        Refused(Observation::NotExecuted),
        Refused(Observation::Unknown),
        Refused(Observation::Verified),
        Observed(Observation::Verified),
        Observed(Observation::NotExecuted),
        Observed(Observation::Unknown),
    ];
    for phase in [NotSubmitted, SubmissionRecorded, SubmissionPhase::Observed] {
        for status in [
            NeedsOperator,
            AwaitingConsent,
            Verifying,
            Verified,
            Denied,
            Unavailable,
            Unknown,
        ] {
            let state = AuthorizationAttempt {
                phase,
                status,
                ..attempt()
            };
            let allowed = match (phase, status) {
                (NotSubmitted, NeedsOperator) => [
                    true, false, true, true, true, true, true, false, false, false, false,
                ],
                (NotSubmitted, AwaitingConsent) => [
                    false, true, true, true, true, true, true, false, false, false, false,
                ],
                (SubmissionRecorded, Verifying) => [
                    false, false, true, true, true, true, true, true, true, true, true,
                ],
                (SubmissionRecorded, Unknown) => [
                    false, false, true, false, false, true, true, true, true, true, false,
                ],
                (NotSubmitted, Unavailable) => [
                    false, false, false, false, false, true, true, false, false, false, false,
                ],
                (SubmissionPhase::Observed, Verified) => [
                    false, false, false, false, false, true, true, true, false, true, false,
                ],
                (SubmissionPhase::Observed, Unavailable | Denied) => [
                    false, false, false, false, false, true, true, true, true, false, false,
                ],
                (SubmissionPhase::Observed, Unknown) => [
                    false, false, false, false, false, true, true, true, true, true, false,
                ],
                _ => [false; 11],
            };
            for (event, valid) in events.into_iter().zip(allowed) {
                let result = transition(&state, event);
                assert_eq!(result.is_ok(), valid, "{phase:?} {status:?} {event:?}");
                if let Ok(next) = result {
                    assert_eq!(next.revision, 1);
                }
            }
        }
    }
    assert!(transition(
        &AuthorizationAttempt {
            revision: u64::MAX,
            ..attempt()
        },
        Submitted
    )
    .is_err());
}

#[test]
fn guided_refusal_and_observation_converge() {
    use Event::*;
    let submitted = transition(&attempt(), Submitted).unwrap();
    let lost = transition(&submitted, Disconnected).unwrap();
    for (observation, status) in [
        (Observation::Verified, NativeStatus::Verified),
        (Observation::NotExecuted, NativeStatus::Denied),
    ] {
        for events in [
            vec![Refused(Observation::Unknown), Observed(observation)],
            vec![Observed(observation), Refused(Observation::Unknown)],
            vec![Refused(observation)],
            vec![Observed(observation), Refused(observation)],
        ] {
            let mut state = lost.clone();
            for event in events {
                state = transition(&state, event).unwrap();
            }
            assert_eq!(state.phase, SubmissionPhase::Observed);
            assert_eq!(state.status, status);
            assert!(state.refused && !state.can_resume());
            assert!(transition(&state, Refused(observation)).is_err());
        }
    }
}

#[test]
fn guided_live_grant_binds_current_call_and_yields_only_handoff() {
    use crate::approval::CallIdentity;
    use crate::gateway::desktop_capability::NativeHandoffRequest;
    use aleph_desktop::shell_auth::{HostBinding, NativeRequest, NativeTarget, TargetLabel};
    let i = intent();
    let call = CallIdentity {
        turn_id: uuid::Uuid::new_v4(),
        call_id: i.call,
    };
    let grant = || {
        LiveGrant::new(
            NativeTarget {
                binding: HostBinding::new("host", "operator").unwrap(),
                operation: NativeRequest::Unlock {
                    purpose: TargetLabel::new("vault").unwrap(),
                },
            },
            VerifiedOrigin::fixture(i.ingress),
            call.clone(),
        )
    };
    let mut sibling = call.clone();
    sibling.call_id = "other".into();
    assert!(grant().consume(&sibling).is_none());
    let mut later = call.clone();
    later.turn_id = uuid::Uuid::new_v4();
    assert!(grant().consume(&later).is_none());
    let request: NativeHandoffRequest = grant().consume(&call).unwrap();
    assert_ne!(request.action_id, call.call_id);
    assert!(uuid::Uuid::parse_str(&request.action_id).is_ok());
    assert_eq!(request.session_key, i.session);
    assert_eq!(request.paired_requester, i.key.requester);
}

#[test]
fn guided_conflicting_receipts_remain_unknown_in_either_order() {
    use Event::*;
    use Observation::{NotExecuted, Verified};
    let submitted = transition(&attempt(), Submitted).unwrap();
    for (first, second) in [(Verified, NotExecuted), (NotExecuted, Verified)] {
        for (a, b, refused) in [
            (Refused(first), Observed(second), true),
            (Observed(first), Refused(second), true),
            (Observed(first), Observed(second), false),
            (Refused(first), Refused(second), true),
        ] {
            let initial = transition(&submitted, a).unwrap();
            let disputed = transition(&initial, b).unwrap_or_else(|_| panic!("{a:?} then {b:?}"));
            assert_eq!(disputed.refused, refused);
            assert_eq!(disputed.phase, SubmissionPhase::Observed);
            assert_eq!(disputed.status, NativeStatus::Unknown);
            assert!(!disputed.can_resume());
            assert!(transition(&disputed, Submitted).is_err());
            for fact in [Verified, NotExecuted] {
                let later = transition(&disputed, Observed(fact)).unwrap();
                assert_eq!(later.status, NativeStatus::Unknown);
                assert_eq!(later.refused, refused);
                assert!(!later.can_resume());
                if !refused {
                    let denied = transition(&later, Refused(fact)).unwrap();
                    assert_eq!(denied.status, NativeStatus::Unknown);
                    assert!(denied.refused && !denied.can_resume());
                }
            }
        }
    }
}

#[test]
fn guided_pre_submit_refusal_survives_transport_loss_in_either_order() {
    use Event::*;
    use NativeStatus::*;
    for status in [NeedsOperator, AwaitingConsent] {
        let start = AuthorizationAttempt {
            status,
            ..attempt()
        };
        for loss in [Disconnected, Timeout, Cancel] {
            let lost = transition(&start, loss).unwrap();
            let cancelled = matches!(loss, Cancel);
            assert_eq!(lost.status, if cancelled { Denied } else { Unavailable });
            assert!(!lost.refused);
            assert!(transition(&lost, Refused(Observation::Verified)).is_err());
            for fact in [Observation::NotExecuted, Observation::Unknown] {
                let early = transition(&start, Refused(fact)).unwrap();
                assert!(transition(&early, loss).is_err());
                let late = transition(&lost, Refused(fact)).unwrap();
                assert_eq!(late.cancelled, cancelled);
                assert!(transition(&late, Refused(fact)).is_err());
                for state in [early, late] {
                    assert_eq!(state.status, Denied);
                    assert_eq!(state.phase, SubmissionPhase::NotSubmitted);
                    assert!(state.refused && !state.can_resume());
                    assert!(transition(&state, Submitted).is_err());
                }
            }
        }
    }
}
