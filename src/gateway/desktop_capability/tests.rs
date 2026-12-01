use aleph_protocol::desktop_capability::{self as wire, DesktopResponse};
use serde_json::json;

use crate::gateway::handlers::HandlerRegistry;
use crate::gateway::lane::Lane;
use crate::gateway::method_admin::method_requires_admin;
use crate::gateway::protocol::JsonRpcRequest;

#[test]
fn desktop_action_and_receipt_use_distinct_lanes_behind_operator_wall() {
    for method in [
        wire::STATUS,
        wire::SESSION_OPEN,
        wire::SESSION_CLOSE,
        wire::WINDOWS,
        wire::SNAPSHOT,
        wire::ACT,
        wire::VERIFY,
        wire::SCREENSHOT,
    ] {
        assert!(method_requires_admin(method), "{method}");
        let expected = if method == wire::ACT {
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
