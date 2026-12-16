//! Capability backend adapter for the Core provider registry.

use crate::capability::backend::CapabilityBackend;
use crate::capability::descriptor::{CapabilityDescriptor, CapabilityId};
use crate::capability::facade::{ResolveError, Scope};
use crate::capability::ownership::{OwnerGeneration, OwnershipTree, VisibilityScope};
use crate::capability::provider::ProviderLifecycle;
use crate::capability::provider_registry::{skill_catalog_id, ProviderEntry, ProviderRegistry};

#[derive(Clone)]
pub struct ProviderBackendAdapter {
    pub registry: ProviderRegistry,
}

impl ProviderBackendAdapter {
    #[must_use]
    pub fn new(registry: ProviderRegistry) -> Self {
        Self { registry }
    }

    pub(crate) fn entry(&self, id: &CapabilityId) -> Option<ProviderEntry> {
        self.registry.entry(id)
    }

    pub(crate) fn entries(&self) -> Vec<ProviderEntry> {
        self.registry.entries()
    }

    pub(crate) fn skill_entry(
        &self,
        id: &CapabilityId,
        visibility: &VisibilityScope,
    ) -> Result<ProviderEntry, ResolveError> {
        self.registry.skill_entry(id, visibility)
    }

    pub(crate) fn admit_skill_entry(
        &self,
        entry: &ProviderEntry,
        tree: &OwnershipTree,
        expected_provider_generation: Option<u64>,
    ) -> Result<(OwnerGeneration, u64), ResolveError> {
        let catalog = self
            .entry(&skill_catalog_id())
            .ok_or(ResolveError::Unknown)?;
        catalog.provider.with_snapshot(|lifecycle| {
            let generation = expected_provider_generation.unwrap_or_else(|| lifecycle.generation());
            let entry_generation = entry
                .skill_binding
                .as_ref()
                .ok_or(ResolveError::Unknown)?
                .provider_generation;
            if entry_generation.is_some_and(|published| published != generation) {
                return Err(ResolveError::StaleProvider);
            }
            lifecycle
                .acquire_call(generation)
                .map_err(|_| ResolveError::StaleProvider)?;
            let owner_generation =
                Self::skill_owner_generation(entry, &catalog, tree).ok_or_else(|| {
                    if tree.is_revoked(&entry.descriptor.id)
                        || tree.is_revoked(&catalog.descriptor.id)
                    {
                        ResolveError::Revoked
                    } else {
                        ResolveError::StaleOwner
                    }
                })?;
            Ok((owner_generation, generation))
        })
    }

    pub(crate) fn describe_skills(
        &self,
        scope: &Scope,
        tree: &OwnershipTree,
    ) -> Vec<CapabilityDescriptor> {
        let Some(catalog) = self.entry(&skill_catalog_id()) else {
            return Vec::new();
        };
        catalog.provider.with_snapshot(|lifecycle| {
            self.registry.map_skill_entries(&scope.visibility, |entry| {
                Self::descriptor_in_scope(&entry.descriptor, scope).then_some(())?;
                Self::project_skill_entry(entry, &catalog, tree, lifecycle)
            })
        })
    }

    pub(crate) fn lookup_skill_descriptor(
        &self,
        id: &CapabilityId,
        visibility: &VisibilityScope,
        tree: &OwnershipTree,
    ) -> Option<CapabilityDescriptor> {
        let catalog = self.entry(&skill_catalog_id())?;
        catalog.provider.with_snapshot(|lifecycle| {
            let entry = self.skill_entry(id, visibility).ok()?;
            Self::project_skill_entry(&entry, &catalog, tree, lifecycle)
        })
    }

    fn project_skill_entry(
        entry: &ProviderEntry,
        catalog: &ProviderEntry,
        tree: &OwnershipTree,
        lifecycle: &ProviderLifecycle,
    ) -> Option<CapabilityDescriptor> {
        if let Some(generation) = entry.skill_binding.as_ref()?.provider_generation {
            lifecycle.acquire_call(generation).ok()?;
        }
        Self::skill_owner_generation(entry, catalog, tree)?;
        Some(entry.descriptor.clone())
    }

    fn skill_owner_generation(
        entry: &ProviderEntry,
        catalog: &ProviderEntry,
        tree: &OwnershipTree,
    ) -> Option<OwnerGeneration> {
        tree.source_binding_generation(
            &entry.skill_binding.as_ref()?.registration,
            &catalog.skill_binding.as_ref()?.registration,
        )
    }

    fn descriptor_in_scope(descriptor: &CapabilityDescriptor, scope: &Scope) -> bool {
        scope.kind.is_none_or(|kind| descriptor.kind == kind)
            && scope
                .namespace
                .as_ref()
                .is_none_or(|namespace| descriptor.id.namespace == *namespace)
            && scope.facet.is_none_or(|facet| descriptor.supports(facet))
    }

    pub(super) fn source_available(entry: &ProviderEntry) -> bool {
        entry.collaboration.as_ref().is_none_or(|binding| {
            entry.provider.is_ready()
                && !binding.withdrawn.is_cancelled()
                && binding
                    .operations
                    .iter()
                    .any(super::collaboration::Operation::visible)
        })
    }

    fn descriptors(&self, scope: &Scope) -> Vec<CapabilityDescriptor> {
        self.entries()
            .into_iter()
            .filter(|entry| {
                Self::source_available(entry)
                    && (entry.collaboration.is_none() || entry.visibility == scope.visibility)
            })
            .map(|entry| {
                // The provider's DECLARED visibility, not the requested
                // scope's. Fabricating the scope's visibility made every
                // provider look visible to whoever asked, while the facade
                // refuses to resolve a provider that has no ownership
                // binding (2026-11-20 severed-wire audit ZF-02). Discovery
                // now reports the visibility the provider actually carries.
                entry.descriptor
            })
            .filter(|descriptor| Self::descriptor_in_scope(descriptor, scope))
            .collect()
    }
}

impl CapabilityBackend for ProviderBackendAdapter {
    fn lookup(&self, id: &CapabilityId) -> Option<CapabilityDescriptor> {
        self.entry(id)
            .filter(Self::source_available)
            .map(|entry| entry.descriptor)
    }

    fn enumerate(&self, scope: &Scope) -> Vec<CapabilityDescriptor> {
        self.descriptors(scope)
    }
}
