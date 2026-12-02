//! Ownership projection for the Resource, resource template and Prompt facets of MCP.

use aleph_mcp_provider_ipc::{CatalogSnapshot, ConnectionStatus};
use sha2::{Digest, Sha256};

use crate::capability::{
    descriptor::{
        CapabilityDescriptor, CapabilityFacets, CapabilityId, CapabilityKind, CapabilityRevision,
        ProjectionMetadata, SchemaRef,
    },
    ownership::{
        LifetimeScope, OwnerRef, OwnershipTree, RegistrationToken, TaskId, VisibilityScope,
    },
};
use crate::extension::visibility::ScopeKey;
use crate::sync_primitives::Arc;

pub(super) struct ResourceOwnership {
    pub(super) tree: Arc<OwnershipTree>,
    pub(super) scope: ScopeKey,
}

pub(super) fn descriptors(
    snapshot: &CatalogSnapshot,
    scope: &ScopeKey,
) -> Vec<CapabilityDescriptor> {
    if snapshot.status != ConnectionStatus::Ready {
        return Vec::new();
    }
    let server = &snapshot.key.server_id;
    let visibility = VisibilityScope {
        workspace: match scope {
            ScopeKey::Global => None,
            ScopeKey::Project(root) => root.to_str().map(str::to_owned),
        },
        ..VisibilityScope::default()
    };
    if matches!(scope, ScopeKey::Project(_)) && visibility.workspace.is_none() {
        return Vec::new();
    }
    let owner = OwnerRef::Task(TaskId(snapshot.key.owner_token.clone()));
    let descriptor = |namespace: &str, name: String, fingerprint: [u8; 32]| CapabilityDescriptor {
        id: CapabilityId {
            namespace: namespace.into(),
            name,
        },
        kind: CapabilityKind::Resource,
        schema: SchemaRef {
            version: 1,
            fingerprint,
        },
        revision: CapabilityRevision(snapshot.revision),
        lifetime: LifetimeScope::External,
        visibility: visibility.clone(),
        owner: owner.clone(),
        services: Vec::new(),
        metadata: ProjectionMetadata {
            surface: Some("mcp".into()),
            health: None,
        },
        facets: CapabilityFacets::default(),
    };
    let mut entries = Vec::new();
    entries.extend(snapshot.resources.iter().map(|resource| {
        descriptor(
            "mcp.resource",
            format!("{server}:{}", resource.uri),
            fingerprint(resource),
        )
    }));
    entries.extend(snapshot.resource_templates.iter().map(|template| {
        descriptor(
            "mcp.resource-template",
            format!("{server}:{}", template.uri_template),
            fingerprint(template),
        )
    }));
    entries.extend(snapshot.prompts.iter().map(|prompt| {
        descriptor(
            "mcp.prompt",
            format!("{server}:{}", prompt.name),
            fingerprint(prompt),
        )
    }));
    entries
}

fn fingerprint(value: &impl serde::Serialize) -> [u8; 32] {
    Sha256::digest(serde_json::to_vec(value).expect("MCP catalog values serialize")).into()
}

impl ResourceOwnership {
    pub(super) fn replace(
        &self,
        previous: &[RegistrationToken],
        snapshot: &CatalogSnapshot,
    ) -> Option<Vec<RegistrationToken>> {
        let entries = descriptors(snapshot, &self.scope)
            .into_iter()
            .map(|descriptor| {
                (
                    descriptor.id,
                    descriptor.owner,
                    descriptor.lifetime,
                    descriptor.visibility,
                )
            });
        match self.tree.replace_source_bindings(previous, None, entries) {
            Ok(tokens) => tokens,
            Err(error) => {
                tracing::warn!(?error, "MCP Resource ownership publication was refused");
                None
            }
        }
    }
}
