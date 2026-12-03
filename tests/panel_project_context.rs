//! Focused private-module tests; ingress acceptance uses the production router.
pub use alephcore::{extension, gateway, projects, sync_primitives};

#[path = "../src/gateway/panel_project_context.rs"]
mod panel_project_context;
