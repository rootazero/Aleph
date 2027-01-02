//! Focused private-module tests; ingress acceptance uses the production router.
pub use alephcore::{extension, gateway, projects, sync_primitives};

#[path = "../src/workbench/catalog_access.rs"]
mod workbench;

#[path = "../src/gateway/panel_project_context.rs"]
mod panel_project_context;

#[test]
fn catalog_access_is_replaced_on_each_handshake() {
    use aleph_protocol::system_hello::Feature::{
        WorkspaceCatalogV1, WorkspaceCatalogV2, WorkspaceV1,
    };
    use panel_project_context::PanelCallerContext;

    let full = [WorkspaceV1, WorkspaceCatalogV1, WorkspaceCatalogV2];
    let caller =
        PanelCallerContext::authenticated(None, Some("panel-device".into())).with_features(&full);
    assert!(caller.catalog.allows(1));
    assert!(caller.catalog.allows(2));
    assert!(!caller.catalog.allows(3));

    let downgraded = caller
        .clone()
        .with_features(&[WorkspaceV1, WorkspaceCatalogV1]);
    assert!(downgraded.catalog.allows(1));
    assert!(!downgraded.catalog.allows(2));

    for incomplete in [
        &[][..],
        &[WorkspaceV1, WorkspaceCatalogV2],
        &[WorkspaceCatalogV1, WorkspaceCatalogV2],
    ] {
        let switched = caller.clone().with_features(incomplete);
        assert!(!switched.catalog.v1 && !switched.catalog.v2);
    }

    let reconnected = PanelCallerContext::authenticated(None, Some("panel-device".into()));
    assert!(!reconnected.catalog.v1 && !reconnected.catalog.v2);
}
