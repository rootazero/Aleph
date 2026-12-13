//! Ownership projection for the Resource, resource template and Prompt facets of MCP.

use std::collections::HashMap;

use aleph_mcp_provider_ipc::{CatalogSnapshot, ConnectionStatus};
use sha2::{Digest, Sha256};

use crate::capability::{
    descriptor::{
        CapabilityDescriptor, CapabilityFacets, CapabilityId, CapabilityKind, CapabilityRevision,
        ProjectionMetadata, SchemaRef,
    },
    ownership::{
        LifetimeScope, OwnerGeneration, OwnerRef, OwnershipTree, RegistrationToken, TaskId,
        VisibilityScope,
    },
};
use crate::extension::visibility::ScopeKey;
use crate::sync_primitives::Arc;

pub(super) struct ResourceOwnership {
    pub(super) tree: Arc<OwnershipTree>,
    pub(super) scope: ScopeKey,
}

#[derive(Default)]
pub(super) struct ResourcePublication {
    descriptors: Vec<CapabilityDescriptor>,
    tokens: Vec<RegistrationToken>,
    by_id: HashMap<CapabilityId, usize>,
}

impl ResourcePublication {
    pub(super) fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }

    pub(super) fn descriptors(
        &self,
        tree: &OwnershipTree,
        visible: impl Fn(&CapabilityDescriptor) -> bool,
    ) -> Vec<CapabilityDescriptor> {
        self.descriptors
            .iter()
            .zip(&self.tokens)
            .filter(|(descriptor, token)| {
                visible(descriptor) && tree.source_binding_generation(token, token).is_some()
            })
            .map(|(descriptor, _)| descriptor.clone())
            .collect()
    }

    pub(super) fn resource(
        &self,
        tree: &OwnershipTree,
        id: &CapabilityId,
    ) -> Option<(CapabilityDescriptor, OwnerGeneration)> {
        let &index = self.by_id.get(id)?;
        let token = &self.tokens[index];
        let generation = tree.source_binding_generation(token, token)?;
        Some((self.descriptors[index].clone(), generation))
    }

    pub(super) fn retire(&mut self, tree: &OwnershipTree) {
        for token in std::mem::take(self).tokens {
            tree.rollback_if_matches(&token);
        }
    }
}

pub(super) fn item_id(server: &str, namespace: &str, name: &str) -> CapabilityId {
    CapabilityId {
        namespace: namespace.into(),
        name: format!("{server}:{name}"),
    }
}

fn descriptors(snapshot: &CatalogSnapshot, scope: &ScopeKey) -> Vec<CapabilityDescriptor> {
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
    let descriptor = |namespace: &str, name: &str, fingerprint: [u8; 32]| CapabilityDescriptor {
        id: item_id(server, namespace, name),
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
    entries.extend(
        snapshot
            .resources
            .iter()
            .map(|resource| descriptor("mcp.resource", &resource.uri, fingerprint(resource))),
    );
    entries.extend(snapshot.resource_templates.iter().map(|template| {
        descriptor(
            "mcp.resource-template",
            &template.uri_template,
            fingerprint(template),
        )
    }));
    entries.extend(
        snapshot
            .prompts
            .iter()
            .map(|prompt| descriptor("mcp.prompt", &prompt.name, fingerprint(prompt))),
    );
    entries
}

fn fingerprint(value: &impl serde::Serialize) -> [u8; 32] {
    Sha256::digest(serde_json::to_vec(value).expect("MCP catalog values serialize")).into()
}

impl ResourceOwnership {
    pub(super) fn replace(
        &self,
        previous: &ResourcePublication,
        snapshot: &CatalogSnapshot,
    ) -> Option<ResourcePublication> {
        let descriptors = descriptors(snapshot, &self.scope);
        let registrations = descriptors.iter().map(|descriptor| {
            (
                descriptor.id.clone(),
                descriptor.owner.clone(),
                descriptor.lifetime,
                descriptor.visibility.clone(),
            )
        });
        let mut tokens =
            match self
                .tree
                .replace_source_bindings(&previous.tokens, None, registrations)
            {
                Ok(tokens) => tokens?,
                Err(error) => {
                    tracing::warn!(?error, "MCP Resource ownership publication was refused");
                    return None;
                }
            };
        let by_id: HashMap<_, _> = descriptors
            .iter()
            .enumerate()
            .map(|(index, descriptor)| (descriptor.id.clone(), index))
            .collect();
        // The tree returns one token per registration in unspecified order.
        tokens.sort_by_cached_key(|token| by_id[token.capability()]);
        Some(ResourcePublication {
            descriptors,
            tokens,
            by_id,
        })
    }
}
