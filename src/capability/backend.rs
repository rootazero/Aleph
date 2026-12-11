//! Capability backend — the storage/query half of the capability contract.
//!
//! `CapabilityBackend` is the trait every concrete registry implements.
//! `ToolBackendAdapter` wraps the existing
//! [`crate::tools::registry::ToolHandlerRegistry`], while
//! [`crate::capability::special::CapabilityHandlerRegistry`] owns the special
//! (terminal / UI) capability records without duplicating their descriptor
//! source. The provider
//! backend ([`crate::capability::provider_backend::ProviderBackendAdapter`])
//! adapts the provider registry as a capability source of truth.

use crate::capability::descriptor::{
    CapabilityDescriptor, CapabilityFacet, CapabilityFacets, CapabilityId, CapabilityKind,
    CapabilityRevision, ProjectionMetadata, SchemaRef,
};
use crate::capability::facade::Scope;
use crate::capability::ownership::{LifetimeScope, OwnerRef, VisibilityScope};
use crate::tools::descriptor::{
    ReplayPolicy, ToolCapabilityDescriptor, ToolSource, canonicalize_json, canonicalize_services,
};
use crate::tools::registry::RegistryEntry;
use sha2::{Digest, Sha256};
use std::sync::{Arc, OnceLock, Weak};

/// Namespace under which the tool backend registers its capabilities.
pub const TOOL_NAMESPACE: &str = "aleph/tools";

/// The storage/query contract every capability registry implements.
///
/// `lookup` resolves one capability by id; `enumerate` lists a scope. Three
/// backends are live — the Tool backend ([`ToolBackendAdapter`]), the provider
/// backend ([`crate::capability::provider_backend::ProviderBackendAdapter`])
/// and the lightweight special-capability handler backend; other descriptor
/// kinds remain descriptive until their owning backend is mounted.
pub trait CapabilityBackend: Send + Sync {
    fn lookup(&self, id: &CapabilityId) -> Option<CapabilityDescriptor>;
    fn enumerate(&self, scope: &Scope) -> Vec<CapabilityDescriptor>;
}

/// The Tool backend: adapts [`crate::tools::registry::ToolHandlerRegistry`]
/// to the capability contract without duplicating it.
pub struct ToolBackendAdapter {
    pub registry: crate::tools::registry::ToolHandlerRegistry,
}

impl ToolBackendAdapter {
    /// Registry removals can be filtered only by their identity.
    pub(super) fn in_scope(id: &CapabilityId, scope: &Scope) -> bool {
        Self::identity_in_scope(CapabilityKind::Tool, &id.namespace, scope)
    }

    fn identity_in_scope(kind: CapabilityKind, namespace: &str, scope: &Scope) -> bool {
        scope.kind.is_none_or(|requested| kind == requested)
            && scope
                .namespace
                .as_deref()
                .is_none_or(|requested| namespace == requested)
    }

    pub(super) fn tool_in_scope(tool: &ToolCapabilityDescriptor, scope: &Scope) -> bool {
        Self::identity_in_scope(CapabilityKind::Tool, TOOL_NAMESPACE, scope)
            && scope
                .facet
                .is_none_or(|facet| tool_facets(tool).contains(facet))
    }

    /// Whether a descriptor falls inside `scope`, including its behavior facet.
    pub(crate) fn descriptor_in_scope(descriptor: &CapabilityDescriptor, scope: &Scope) -> bool {
        Self::identity_in_scope(descriptor.kind, &descriptor.id.namespace, scope)
            && scope.facet.is_none_or(|facet| descriptor.supports(facet))
    }

    pub(super) fn source_allowed(
        source: &ToolSource,
        visibility: &crate::extension::visibility::VisibilityCtx,
    ) -> bool {
        let owner = match source {
            ToolSource::Extension { plugin_id } => Some(plugin_id.as_str()),
            ToolSource::Mcp { server_id } => {
                crate::extension::mcp_config::owning_plugin_of_server_id(server_id)
            }
            _ => None,
        };
        owner.is_none_or(|owner| {
            crate::extension::visibility::PluginInstanceKey::runtime_key_allowed(owner, visibility)
        })
    }

    /// `(descriptors, revision)` from ONE registry generation.
    ///
    /// Both halves come from a single `canonical_publication()` load, so a
    /// caller can never pair descriptors from generation N with a revision from
    /// N+1. A caller that needs a `CapabilitySnapshot` should take it from here
    /// rather than from `enumerate` + a separate `revision()` read (two loads
    /// can tear). NOTE: `ZahirFacade::describe` does not go through this
    /// method — it reads its own registry snapshot and filters it itself.
    #[cfg(test)]
    #[must_use]
    pub fn snapshot_capabilities(&self, scope: &Scope) -> (Vec<CapabilityDescriptor>, u64) {
        let snap = self.registry.canonical_publication();
        let visibility = crate::extension::visibility::VisibilityCtx::for_authorized_run();
        let capabilities = snap
            .entries()
            .values()
            .filter(|entry| Self::source_allowed(&entry.descriptor.source, &visibility))
            .filter(|entry| Self::tool_in_scope(&entry.descriptor, scope))
            .map(|entry| {
                let mut descriptor = project_tool_entry(entry);
                // The registry descriptor is identity-level; the facade binds
                // the returned descriptor to the requested visibility scope.
                descriptor.visibility = scope.visibility.clone();
                descriptor
            })
            .collect();
        (capabilities, snap.revision())
    }
}

impl CapabilityBackend for ToolBackendAdapter {
    fn lookup(&self, id: &CapabilityId) -> Option<CapabilityDescriptor> {
        if id.namespace != TOOL_NAMESPACE {
            return None;
        }
        self.registry
            .resolve_entry(&id.name)
            .filter(|entry| {
                Self::source_allowed(
                    &entry.descriptor.source,
                    &crate::extension::visibility::VisibilityCtx::for_authorized_run(),
                )
            })
            .map(|entry| project_tool_entry(&entry))
    }

    fn enumerate(&self, scope: &Scope) -> Vec<CapabilityDescriptor> {
        let snapshot = self.registry.entries_snapshot();
        let visibility = crate::extension::visibility::VisibilityCtx::for_authorized_run();
        snapshot
            .values()
            .filter(|entry| Self::source_allowed(&entry.descriptor.source, &visibility))
            .filter(|entry| Self::tool_in_scope(&entry.descriptor, scope))
            .map(project_tool_entry)
            .collect()
    }
}

/// The lazy schema fingerprint belongs to the exact published descriptor.
/// The weak reference also prevents in-place mutation through Arc::get_mut.
pub(crate) struct PublishedToolSchema {
    descriptor: Weak<ToolCapabilityDescriptor>,
    fingerprint: OnceLock<[u8; 32]>,
}

impl PublishedToolSchema {
    pub(crate) fn new(descriptor: &Arc<ToolCapabilityDescriptor>) -> Self {
        Self {
            descriptor: Arc::downgrade(descriptor),
            fingerprint: OnceLock::new(),
        }
    }
}

pub(super) fn project_tool_entry(entry: &RegistryEntry) -> CapabilityDescriptor {
    let tool = &entry.descriptor;
    let fingerprint = entry
        .projection_schema
        .as_ref()
        .filter(|schema| std::ptr::eq(schema.descriptor.as_ptr(), Arc::as_ptr(tool)))
        .map_or_else(
            || tool_schema_fingerprint(tool),
            |schema| {
                *schema
                    .fingerprint
                    .get_or_init(|| tool_schema_fingerprint(tool))
            },
        );
    with_fingerprint(tool, fingerprint)
}

#[cfg(test)]
pub(super) fn to_descriptor(tool: &ToolCapabilityDescriptor) -> CapabilityDescriptor {
    with_fingerprint(tool, tool_schema_fingerprint(tool))
}

fn tool_schema_fingerprint(tool: &ToolCapabilityDescriptor) -> [u8; 32] {
    let mut schema_bytes = Vec::new();
    canonicalize_json(&tool.input_schema, &mut schema_bytes);
    canonicalize_services(&tool.services, &mut schema_bytes);
    let digest = Sha256::digest(&schema_bytes);
    let mut fingerprint = [0u8; 32];
    fingerprint.copy_from_slice(&digest);
    fingerprint
}

fn with_fingerprint(
    tool: &ToolCapabilityDescriptor,
    fingerprint: [u8; 32],
) -> CapabilityDescriptor {
    CapabilityDescriptor {
        id: CapabilityId {
            namespace: TOOL_NAMESPACE.to_string(),
            name: tool.name.clone(),
        },
        kind: CapabilityKind::Tool,
        schema: SchemaRef {
            version: tool.schema_version,
            fingerprint,
        },
        revision: CapabilityRevision(tool.revision),
        lifetime: LifetimeScope::Runtime,
        visibility: VisibilityScope::default(),
        owner: OwnerRef::Runtime,
        services: tool.services.clone(),
        metadata: ProjectionMetadata::default(),
        facets: tool_facets(tool),
    }
}

pub(super) fn tool_facets(tool: &ToolCapabilityDescriptor) -> CapabilityFacets {
    let facets = CapabilityFacets::new().with(CapabilityFacet::Callable);
    if tool.replay_policy == ReplayPolicy::Unsafe
        || matches!(
            tool.source,
            ToolSource::Mcp { .. } | ToolSource::Extension { .. }
        )
    {
        return facets.with(CapabilityFacet::ExternalEffect);
    }
    facets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::descriptor::{CapabilityFacet, CapabilityId, CapabilityKind};
    use crate::session::events::ToolOutput;
    use crate::sync_primitives::Arc;
    use crate::tools::descriptor::ToolCapabilityDescriptor;
    use crate::tools::handlers::ToolHandler;
    use crate::tools::registry::ToolHandlerRegistry;
    use crate::tools::service::{ToolDefinition, ToolDefinitionMetadata, ToolError, ToolSource};
    use async_trait::async_trait;
    use serde_json::json;

    fn fake_def(name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.to_string(),
            description: format!("desc {name}"),
            input_schema: json!({"type": "object", "properties": {}}),
            source: ToolSource::Builtin,
            metadata: ToolDefinitionMetadata::default(),
        }
    }

    struct FakeHandler {
        name: String,
    }

    #[async_trait]
    impl ToolHandler for FakeHandler {
        async fn invoke(&self, _input: serde_json::Value) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput {
                value: json!({"tool": self.name}),
                metadata: Default::default(),
            })
        }
        fn definition(&self) -> ToolDefinition {
            fake_def(&self.name)
        }
    }

    fn fake_handler(name: &str) -> FakeHandler {
        FakeHandler {
            name: name.to_string(),
        }
    }
    #[test]
    fn published_schema_fingerprint_tracks_descriptor_identity() {
        let registry = ToolHandlerRegistry::new();
        let definition = fake_def("probe");
        let descriptor = ToolCapabilityDescriptor::from_definition(&definition, 0);
        registry
            .register(descriptor, Arc::new(fake_handler("probe")))
            .unwrap();
        let original = registry.resolve_entry("probe").unwrap();
        let first = project_tool_entry(&original);
        assert_eq!(first, to_descriptor(&original.descriptor));

        let mut changed = original.clone();
        Arc::make_mut(&mut changed.descriptor).input_schema = json!({"type": "boolean"});
        let projected = project_tool_entry(&changed);
        assert_eq!(projected, to_descriptor(&changed.descriptor));
        assert_ne!(projected.schema.fingerprint, first.schema.fingerprint);
        assert_eq!(project_tool_entry(&original), first);
    }

    #[test]
    fn required_resource_roundtrips_canonical_metadata() {
        let dependency = json!([{
            "relation": "requires", "target": {"namespace": "aleph/resources", "name": "memory.runtime"}
        }]);
        let mut wire = serde_json::to_value(fake_def("memory_search")).unwrap();
        wire["metadata"]["services"] = dependency.clone();
        let descriptor =
            ToolCapabilityDescriptor::from_definition(&serde_json::from_value(wire).unwrap(), 1);
        let services = to_descriptor(&descriptor).services;
        assert_eq!(services.len(), 1);
        assert_eq!(services[0].target.namespace, "aleph/resources");
        assert_eq!(services[0].target.name, "memory.runtime");
        assert_eq!(
            services[0].relation,
            crate::capability::descriptor::ServiceRelation::Requires
        );
    }

    #[test]
    fn tool_name_round_trips_to_descriptor() {
        let reg = ToolHandlerRegistry::new();
        let desc = ToolCapabilityDescriptor::from_definition(&fake_def("hello"), 0);
        reg.register(desc, Arc::new(fake_handler("hello"))).unwrap();
        let backend = ToolBackendAdapter { registry: reg };
        let d = backend
            .lookup(&CapabilityId {
                namespace: "aleph/tools".into(),
                name: "hello".into(),
            })
            .unwrap();
        assert_eq!(d.kind, CapabilityKind::Tool);
        assert_eq!(d.revision.0, 1);
    }

    #[test]
    fn tool_descriptor_exposes_orthogonal_behavior_facets() {
        let descriptor = to_descriptor(&ToolCapabilityDescriptor::from_definition(
            &fake_def("facets"),
            0,
        ));

        assert!(descriptor.supports(CapabilityFacet::Callable));
        assert!(!descriptor.supports(CapabilityFacet::ProviderLifecycle));
        assert!(!descriptor.supports(CapabilityFacet::EventSource));
        assert!(descriptor.supports(CapabilityFacet::ExternalEffect));
    }

    #[test]
    fn snapshot_returns_descriptors_and_revision_from_one_publication() {
        let reg = ToolHandlerRegistry::new();
        reg.register(
            ToolCapabilityDescriptor::from_definition(&fake_def("snapshot"), 0),
            Arc::new(fake_handler("snapshot")),
        )
        .unwrap();
        let backend = ToolBackendAdapter { registry: reg };
        let callable = Scope {
            facet: Some(CapabilityFacet::Callable),
            ..Scope::default()
        };
        let events = Scope {
            facet: Some(CapabilityFacet::EventSource),
            ..Scope::default()
        };

        let (capabilities, revision) = backend.snapshot_capabilities(&callable);
        assert_eq!(capabilities.len(), 1);
        assert_eq!(capabilities[0].kind, CapabilityKind::Tool);
        assert_eq!(revision, 1);
        assert!(backend.snapshot_capabilities(&events).0.is_empty());
    }

    #[test]
    fn snapshot_filters_by_behavior_facet_without_changing_kind() {
        let reg = ToolHandlerRegistry::new();
        reg.register(
            ToolCapabilityDescriptor::from_definition(&fake_def("callable"), 0),
            Arc::new(fake_handler("callable")),
        )
        .unwrap();
        let backend = ToolBackendAdapter { registry: reg };
        let callable = Scope {
            facet: Some(CapabilityFacet::Callable),
            ..Scope::default()
        };
        let events = Scope {
            facet: Some(CapabilityFacet::EventSource),
            ..Scope::default()
        };

        assert_eq!(backend.snapshot_capabilities(&callable).0.len(), 1);
        assert!(backend.snapshot_capabilities(&events).0.is_empty());
        assert_eq!(
            backend.snapshot_capabilities(&callable).0[0].kind,
            CapabilityKind::Tool
        );
    }
    #[test]
    fn to_descriptor_fingerprint_is_canonical_and_stable() {
        let a = ToolCapabilityDescriptor::from_definition(
            &ToolDefinition {
                name: "fp".to_string(),
                description: "fp".to_string(),
                input_schema: serde_json::from_str(
                    r#"{"type":"object","properties":{"b":{"type":"string"},"a":{"type":"number"}}}"#,
                )
                .unwrap(),
                source: ToolSource::Builtin,
                metadata: ToolDefinitionMetadata::default(),
            },
            0,
        );
        let b = ToolCapabilityDescriptor::from_definition(
            &ToolDefinition {
                name: "fp".to_string(),
                description: "fp".to_string(),
                input_schema: serde_json::from_str(
                    r#"{"type":"object","properties":{"a":{"type":"number"},"b":{"type":"string"}}}"#,
                )
                .unwrap(),
                source: ToolSource::Builtin,
                metadata: ToolDefinitionMetadata::default(),
            },
            0,
        );
        let da = to_descriptor(&a);
        let db = to_descriptor(&b);
        // Same schema, different key order → same fingerprint.
        assert_eq!(da.schema.fingerprint, db.schema.fingerprint);
        assert_ne!(da.schema.fingerprint, [0u8; 32]);
    }
}
