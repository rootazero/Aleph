use super::*;
use aleph_protocol::desktop_bridge::methods::ax::AxMutation;
use tokio::time::advance;

fn action(session_id: &str, request_id: &str) -> DesktopActRequest {
    DesktopActRequest {
        session_id: session_id.into(),
        request_id: request_id.into(),
        element: "element".into(),
        mutation: AxMutation::SetValue {
            value: "one".into(),
        },
    }
}

#[tokio::test(start_paused = true)]
async fn desktop_session_capacity_and_retention() {
    let sessions = DesktopSessions::default();
    let id = sessions.open("owner").unwrap().session_id;
    for _ in 1..128 {
        sessions.open("owner").unwrap();
    }
    assert_eq!(
        sessions.open("owner").unwrap_err(),
        DesktopErrorCode::CapacityExceeded
    );
    for n in 0..256 {
        let request = action(&id, &format!("request-{n}"));
        let DesktopActionAdmission::New(ticket) = sessions.admit_action("owner", &request).unwrap()
        else {
            panic!("new request did not reserve a receipt");
        };
        assert!(ticket.claim_submission().is_ok());
        ticket.settle(DesktopReceiptState::Succeeded, None, None);
    }
    assert!(matches!(
        sessions.admit_action("owner", &action(&id, "request-256")),
        Err(DesktopErrorCode::CapacityExceeded)
    ));
    advance(Duration::from_secs(34 * 60)).await;
    let retained_at_34m = sessions.get_receipt("owner", &id, "request-0").is_ok();
    assert!(retained_at_34m);
    assert!(matches!(
        sessions.active("owner", &id),
        Err(DesktopErrorCode::SessionUnavailable)
    ));
    advance(Duration::from_secs(60)).await;
    let retained_at_35m = sessions.get_receipt("owner", &id, "request-0").is_ok();
    assert!(!retained_at_35m);
    assert!(sessions.open("owner").is_ok());
}

#[tokio::test(start_paused = true)]
async fn desktop_session_serializes_close_and_submission() {
    let sessions = DesktopSessions::default();
    let id = sessions.open("owner").unwrap().session_id;
    let request = action(&id, "request-1");
    let DesktopActionAdmission::New(ticket) = sessions.admit_action("owner", &request).unwrap()
    else {
        panic!("new request did not reserve a receipt");
    };
    assert_eq!(
        sessions.get_receipt("other", &id, "request-1"),
        Err(DesktopErrorCode::SessionUnavailable)
    );
    let mut distinct = request.clone();
    distinct.mutation = AxMutation::SetValue {
        value: "two".into(),
    };
    assert!(matches!(
        sessions.admit_action("owner", &distinct),
        Err(DesktopErrorCode::RequestConflict)
    ));
    assert!(matches!(
        sessions.admit_action("owner", &action(&id, "request-2")),
        Err(DesktopErrorCode::ActionPending)
    ));
    assert!(
        matches!(sessions.admit_action("owner", &request), Ok(DesktopActionAdmission::Existing(receipt)) if receipt.delivery == DesktopDelivery::Undelivered)
    );
    sessions.close("owner", &id).unwrap();
    let closed = sessions.get_receipt("owner", &id, "request-1").unwrap();
    assert_eq!(closed.state, DesktopReceiptState::Refused);
    assert_eq!(closed.delivery, DesktopDelivery::Undelivered);
    assert_eq!(
        ticket.claim_submission(),
        Err(DesktopErrorCode::SessionUnavailable)
    );
    assert!(ticket.approval_cancel.is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn desktop_session_expiry_precedes_a_delayed_native_claim() {
    let sessions = DesktopSessions::default();
    let id = sessions.open("owner").unwrap().session_id;
    advance(SESSION_LIFETIME - Duration::from_secs(1)).await;
    let DesktopActionAdmission::New(ticket) = sessions
        .admit_action("owner", &action(&id, "request-1"))
        .unwrap()
    else {
        panic!("new request did not reserve a receipt");
    };
    advance(Duration::from_secs(1)).await;
    assert_eq!(
        ticket.claim_submission(),
        Err(DesktopErrorCode::SessionUnavailable)
    );
    let expired = sessions.get_receipt("owner", &id, "request-1").unwrap();
    assert_eq!(expired.state, DesktopReceiptState::Refused);
    assert_eq!(expired.delivery, DesktopDelivery::Undelivered);
}

#[tokio::test(start_paused = true)]
async fn desktop_session_status_settles_elapsed_submission_deadline() {
    let sessions = DesktopSessions::default();
    let id = sessions.open("owner").unwrap().session_id;
    sessions
        .admit_action("owner", &action(&id, "first"))
        .unwrap();
    advance(PRE_SUBMISSION_LIFETIME).await;
    let receipt = sessions.get_receipt("owner", &id, "first").unwrap();
    assert_eq!(receipt.state, DesktopReceiptState::Refused);
    assert_eq!(
        receipt.error.unwrap().code,
        DesktopErrorCode::ApprovalRefused
    );
    assert!(matches!(
        sessions.admit_action("owner", &action(&id, "next")),
        Ok(DesktopActionAdmission::New(_))
    ));
}

#[tokio::test]
async fn desktop_session_refusal_cannot_overwrite_a_claimed_action() {
    let sessions = DesktopSessions::default();
    let id = sessions.open("owner").unwrap().session_id;
    let DesktopActionAdmission::New(ticket) = sessions
        .admit_action("owner", &action(&id, "request-1"))
        .unwrap()
    else {
        panic!("new request did not reserve a receipt");
    };
    assert!(ticket.claim_submission().is_ok());
    sessions.close("owner", &id).unwrap();
    assert!(!ticket.refuse_before_submission(DesktopCommandError {
        code: DesktopErrorCode::SessionUnavailable,
        message: "The desktop session is unavailable.".into(),
        recovery: None,
    }));
    assert_eq!(ticket.current().delivery, DesktopDelivery::Unknown);
    ticket.settle(DesktopReceiptState::Succeeded, None, None);
    assert_eq!(ticket.current().state, DesktopReceiptState::Succeeded);
    assert_eq!(ticket.current().delivery, DesktopDelivery::Submitted);
}

#[tokio::test]
async fn a_provider_can_prove_a_claimed_action_was_undelivered() {
    let sessions = DesktopSessions::default();
    let id = sessions.open("owner").unwrap().session_id;
    let DesktopActionAdmission::New(ticket) = sessions
        .admit_action("owner", &action(&id, "request-1"))
        .unwrap()
    else {
        panic!("new request did not reserve a receipt");
    };
    assert!(ticket.claim_submission().is_ok());
    ticket.settle(DesktopReceiptState::Refused, None, None);
    let receipt = sessions.get_receipt("owner", &id, "request-1").unwrap();
    assert_eq!(receipt.state, DesktopReceiptState::Refused);
    assert_eq!(receipt.delivery, DesktopDelivery::Undelivered);
}
