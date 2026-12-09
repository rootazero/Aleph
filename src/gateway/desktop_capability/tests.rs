use aleph_protocol::desktop_capability::{self as wire, DesktopResponse};
use serde_json::json;

use crate::gateway::handlers::HandlerRegistry;
use crate::gateway::lane::Lane;
use crate::gateway::method_admin::method_requires_admin;
use crate::gateway::protocol::JsonRpcRequest;

use super::session::{DesktopBatchAdmission, DesktopSessions};

#[tokio::test]
async fn desktop_batch_reserves_session_and_replays_a_settled_prefix_after_close() {
    use wire::{
        DesktopBatchStepReceipt as Step, DesktopDelivery as Delivery, DesktopErrorCode as Code,
        DesktopReceiptState as State,
    };

    let sessions = DesktopSessions::default();
    let session = sessions.open("owner").unwrap().session_id;
    let action = json!({"element":"ref","mutation":{"kind":"set_value","value":"fixture"}});
    let request: wire::DesktopBatchRequest = serde_json::from_value(json!({
        "session_id": session, "request_id": "batch", "plan": {"actions":[action, action, action]},
    }))
    .unwrap();
    let single: wire::DesktopActRequest = serde_json::from_value(json!({
        "session_id":session,"request_id":"single","element":"ref","mutation":action["mutation"],
    }))
    .unwrap();
    assert!(matches!(
        sessions.admit_batch("owner", &request, || Err(Code::StaleReference)),
        Err(Code::StaleReference)
    ));
    assert!(matches!(
        sessions.get_batch_receipt("owner", &session, "batch"),
        Err(Code::RequestUnavailable)
    ));
    let DesktopBatchAdmission::New(batch) =
        sessions.admit_batch("owner", &request, || Ok(())).unwrap()
    else {
        panic!("new batch")
    };
    assert!(matches!(
        sessions.admit_action("owner", &single),
        Err(Code::ActionPending)
    ));
    let first = batch.start_step(0).unwrap();
    assert!(first.escape_allows(Some(3)));
    first.claim_submission().unwrap();
    let pending = sessions
        .get_batch_receipt("owner", &session, "batch")
        .unwrap();
    assert!(matches!(
        pending.results[0],
        Step::Pending {
            delivery: Delivery::Unknown
        }
    ));
    first.settle(State::Succeeded, Some(wire::DesktopEffect::Confirmed), None);
    batch.record_step(0, first.current());
    let second = batch.start_step(1).unwrap();
    assert!(second.escape_allows(Some(3)));
    assert!(!second.escape_allows(Some(4)));
    second.claim_submission().unwrap();
    sessions.close("owner", &session).unwrap();
    second.settle(
        State::Unknown,
        None,
        Some(super::dispatch::command_error(Code::DeliveryUnknown)),
    );
    batch.record_step(1, second.current());
    assert!(matches!(batch.start_step(2), Err(Code::SessionUnavailable)));
    batch.finish(State::Unknown, second.current().error, None);
    let DesktopBatchAdmission::Existing(receipt) = sessions
        .admit_batch("owner", &request, || panic!("replay must bypass preflight"))
        .unwrap()
    else {
        panic!("replayed batch")
    };
    assert_eq!(receipt.delivered_count, 1);
    assert_eq!(receipt.state, State::Unknown);
    assert!(matches!(
        receipt.results[..],
        [
            Step::Completed { .. },
            Step::DeliveryUnknown { .. },
            Step::NotStarted
        ]
    ));
    let mut changed = request.clone();
    changed.plan.actions[0].element = "other".into();
    assert!(matches!(
        sessions.admit_batch("owner", &changed, || panic!(
            "conflict must bypass preflight"
        )),
        Err(Code::RequestConflict)
    ));
    assert!(matches!(
        sessions.get_batch_receipt("somebody else", &session, "batch"),
        Err(Code::SessionUnavailable)
    ));
}

#[tokio::test]
async fn desktop_batch_older_and_oversized_observations_offer_read_only_recovery() {
    use wire::{DesktopBatchObservationReceipt as Observation, DesktopReceiptState as State};

    let sessions = DesktopSessions::default();
    let session = sessions.open("owner").unwrap().session_id;
    for (id, data) in [
        ("first", json!("first")),
        ("second", json!("second")),
        ("oversized", json!("x".repeat(wire::MAX_BATCH_BYTES))),
    ] {
        let request = serde_json::from_value(json!({
            "session_id":session,"request_id":id,"plan": {
                "actions":[{"element":"ref","mutation":{"kind":"set_value","value":"fixture"}}],
                "observe":{"kind":"snapshot","pid":1,"window_id":2},
            },
        }))
        .unwrap();
        let DesktopBatchAdmission::New(batch) =
            sessions.admit_batch("owner", &request, || Ok(())).unwrap()
        else {
            panic!("new batch");
        };
        let step = batch.start_step(0).unwrap();
        step.claim_submission().unwrap();
        step.settle(State::Succeeded, None, None);
        batch.record_step(0, step.current());
        batch.finish(
            State::Succeeded,
            None,
            Some(Observation::Completed {
                data: Some(data),
                recovery: None,
            }),
        );
    }
    for (id, expected) in [
        ("first", None),
        ("second", Some(json!("second"))),
        ("oversized", None),
    ] {
        let receipt = sessions.get_batch_receipt("owner", &session, id).unwrap();
        assert_eq!(receipt.delivered_count, 1);
        let Some(Observation::Completed { data, recovery }) = receipt.observation else {
            panic!("completed observation");
        };
        assert_eq!(
            recovery,
            expected
                .is_none()
                .then_some(wire::DesktopRecovery::RepeatObservation)
        );
        assert_eq!(data, expected);
    }
}

#[test]
fn desktop_action_and_receipt_use_distinct_lanes_behind_operator_wall() {
    for method in [
        wire::STATUS,
        wire::SESSION_OPEN,
        wire::SESSION_CLOSE,
        wire::WINDOWS,
        wire::SNAPSHOT,
        wire::ACT,
        wire::BATCH,
        wire::VERIFY,
        wire::SCREENSHOT,
    ] {
        assert!(method_requires_admin(method), "{method}");
        let expected = if matches!(method, wire::ACT | wire::BATCH) {
            Lane::Execute
        } else {
            Lane::Query
        };
        assert_eq!(Lane::for_method(method), expected, "{method}");
    }
}

#[tokio::test]
async fn desktop_registered_handlers_reject_unverified_connections() {
    let mut handlers = HandlerRegistry::new();
    let registry = crate::tools::ToolHandlerRegistry::new();
    let facade =
        crate::capability::zahir_facade::ZahirFacade::new(registry.clone(), Default::default());
    super::register_handlers(&mut handlers, std::sync::Arc::new(registry), facade, None);
    let request = JsonRpcRequest::new(wire::SESSION_OPEN, Some(json!({})), Some(json!(1)));
    let response = handlers.handle(&request).await;
    let result: DesktopResponse =
        serde_json::from_value(response.result.expect("typed response")).unwrap();
    assert_eq!(
        result.error.unwrap().code,
        wire::DesktopErrorCode::PairingRequired
    );
}
