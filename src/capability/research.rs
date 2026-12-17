//! Research controls, model contributions and invalidations share one runtime binding.

use super::{
    descriptor::CapabilityId,
    facade::{BackendLease, ResolveError, Zahir},
    owned_resource::{
        OwnedResource, ResourceAudience, ResourceContract, ResourceOrder, ResourceSource,
    },
    ownership::VisibilityScope,
    projection_host::{projection_host, ProjectionHost},
    zahir_facade::ZahirFacade,
};
use crate::sync_primitives::Arc;

fn id() -> CapabilityId {
    CapabilityId {
        namespace: "aleph/chat".into(),
        name: "research".into(),
    }
}

pub(crate) fn registration() -> OwnedResource {
    let mut contract = ResourceContract::operator(
        &serde_json::json!({
            "contract_version": 1, "scope": "session_owner",
            "read": ["research.list", "research.get"], "write": "research.update",
            "write_scope": "connected_owner", "contribute": "research_contribute",
            "contribution_scope": "research_run",
            "topic": crate::gateway::event_emitter::research::TOPIC,
            "revision": "decimal_string",
            "actions": ["pause", "resume", "stop", "add_question", "edit_question", "remove_question",
                "add_source", "exclude_source", "restore_source", "set_scope", "edit_query", "decide_queries",
                "decide_query", "confirm_experiment", "export_report"]
        }),
        ResourceOrder::SessionPlan,
    );
    contract.audience = ResourceAudience::MemberAndOperator;
    OwnedResource::new(id(), &contract, ResourceSource::Static)
}

pub(crate) struct ResearchLease {
    facade: Arc<ZahirFacade>,
    lease: BackendLease,
}

pub(crate) fn acquire() -> Result<ResearchLease, ResolveError> {
    ResearchLease::capture(projection_host().ok_or(ResolveError::Unknown)?)
}

impl ResearchLease {
    fn capture(host: &ProjectionHost) -> Result<Self, ResolveError> {
        let facade = host.facade();
        let visibility = VisibilityScope {
            principal: crate::gateway::visibility::ambient_principal(),
            ..Default::default()
        };
        let lease = facade.resolve_public_resource_for_call(&id(), &visibility)?;
        Ok(Self { facade, lease })
    }

    pub(crate) fn validate(&self) -> Result<(), ResolveError> {
        self.facade.validate_lease(&self.lease)
    }

    /// Validate after any queue delay. Never hold a registry lock during storage I/O.
    pub(crate) fn with_current<T>(&self, call: impl FnOnce() -> T) -> Result<T, ResolveError> {
        self.validate()?;
        Ok(call())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::ownership::OwnershipTree;
    use crate::tools::registry::ToolHandlerRegistry;

    #[test]
    fn research_contract_lists_all_owner_actions() {
        let resource = registration();
        let actions = resource.contract.schema["actions"].as_array().unwrap();
        let mut names: Vec<_> = actions
            .iter()
            .map(|action| action.as_str().unwrap())
            .collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "add_question",
                "add_source",
                "confirm_experiment",
                "decide_queries",
                "decide_query",
                "edit_query",
                "edit_question",
                "exclude_source",
                "export_report",
                "pause",
                "remove_question",
                "restore_source",
                "resume",
                "set_scope",
                "stop",
            ]
        );
    }

    #[tokio::test]
    async fn research_revocation_blocks_read_and_write() {
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(ToolHandlerRegistry::new(), tree.clone());
        assert!(ResearchLease::capture(&host).is_err());
        host.mount_gateway_resources().unwrap();
        let read = ResearchLease::capture(&host).unwrap();
        let write = ResearchLease::capture(&host).unwrap();
        read.validate().unwrap();
        write.validate().unwrap();
        assert!(tree.revoke(&id()));
        let mut successful_calls = 0;
        for lease in [read, write] {
            let result = lease.with_current(|| successful_calls += 1);
            assert!(result.is_err());
        }
        assert_eq!(successful_calls, 0);
        assert!(ResearchLease::capture(&host).is_err());
        host.close_and_await().await;
    }
}
