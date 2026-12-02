//! Commit and revoke the complete discovery view of an exact MCP connection.

use aleph_mcp_provider_ipc::{CatalogSnapshot, ConnectionKey, ConnectionStatus};
use tokio::sync::watch;

use super::provider_resources::{self, ResourceOwnership};
use crate::capability::{
    descriptor::CapabilityDescriptor,
    ownership::{OwnerGeneration, RegistrationToken},
};
use crate::sync_primitives::Arc;

#[derive(Default)]
struct CatalogState {
    announced_revision: Option<u64>,
    snapshot: Option<Arc<CatalogSnapshot>>,
    retired: bool,
    resources: Vec<RegistrationToken>,
}

/// One catalog belongs to one Core-issued key for its entire lifetime. Old
/// handlers keep this cell, so retaining a handler cannot follow a replacement.
pub(super) struct BindingCatalog {
    key: ConnectionKey,
    state: watch::Sender<CatalogState>,
    resource_ownership: Option<ResourceOwnership>,
}

impl BindingCatalog {
    pub(super) fn new(key: ConnectionKey, resource_ownership: Option<ResourceOwnership>) -> Self {
        Self {
            key,
            state: watch::Sender::new(CatalogState::default()),
            resource_ownership,
        }
    }

    pub(super) const fn key(&self) -> &ConnectionKey {
        &self.key
    }

    /// Record the provider's revision before requesting the whole snapshot.
    /// A newer notification can overtake an older snapshot reply on the pipe.
    pub(super) fn announce(&self, key: &ConnectionKey, revision: u64) -> bool {
        if key != &self.key {
            return false;
        }
        self.state.send_if_modified(|state| {
            if state.retired
                || state
                    .announced_revision
                    .is_some_and(|seen| revision <= seen)
            {
                return false;
            }
            let had_current_resources = !state.resources.is_empty()
                && state.snapshot.as_ref().map(|view| view.revision) == state.announced_revision;
            state.announced_revision = Some(revision);
            if let Some(ownership) = self
                .resource_ownership
                .as_ref()
                .filter(|_| had_current_resources)
            {
                ownership.tree.notify_source_bindings_changed();
            }
            true
        })
    }

    /// Replace all facets together. A replay or a late message for a retired
    /// key cannot become the catalog of a live binding.
    pub(super) fn commit(&self, snapshot: CatalogSnapshot) -> bool {
        if snapshot.key != self.key {
            return false;
        }
        self.state.send_if_modified(|state| {
            if state.retired
                || state
                    .announced_revision
                    .is_some_and(|revision| snapshot.revision < revision)
                || state
                    .snapshot
                    .as_ref()
                    .is_some_and(|current| snapshot.revision <= current.revision)
            {
                return false;
            }
            let had_resources = !state.resources.is_empty();
            if let Some(ownership) = &self.resource_ownership {
                let Some(resources) = ownership.replace(&state.resources, &snapshot) else {
                    return false;
                };
                state.resources = resources;
            }
            state.announced_revision = Some(snapshot.revision);
            state.snapshot = Some(Arc::new(snapshot));
            if let Some(ownership) = self
                .resource_ownership
                .as_ref()
                .filter(|_| had_resources || !state.resources.is_empty())
            {
                ownership.tree.notify_source_bindings_changed();
            }
            true
        })
    }

    /// The latest committed status remains available to passive observers even
    /// while a newer snapshot is being fetched.
    pub(super) fn snapshot(&self) -> Option<Arc<CatalogSnapshot>> {
        self.state.borrow().snapshot.clone()
    }

    pub(super) fn has_current_snapshot(&self) -> bool {
        let state = self.state.borrow();
        !state.retired
            && state
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| state.announced_revision == Some(snapshot.revision))
    }

    pub(super) fn ready(&self) -> Option<Arc<CatalogSnapshot>> {
        let state = self.state.borrow();
        let snapshot = state.snapshot.as_ref()?;
        (snapshot.status == ConnectionStatus::Ready
            && state.announced_revision == Some(snapshot.revision))
        .then(|| Arc::clone(snapshot))
    }

    pub(super) fn resources(&self) -> Vec<(CapabilityDescriptor, OwnerGeneration)> {
        let Some(ownership) = &self.resource_ownership else {
            return Vec::new();
        };
        let state = self.state.borrow();
        let Some(snapshot) = &state.snapshot else {
            return Vec::new();
        };
        if state.retired || state.announced_revision != Some(snapshot.revision) {
            return Vec::new();
        }
        provider_resources::descriptors(snapshot, &ownership.scope)
            .into_iter()
            .filter_map(|descriptor| {
                let token = state
                    .resources
                    .iter()
                    .find(|token| token.capability() == &descriptor.id)?;
                let generation = ownership.tree.source_binding_generation(token, token)?;
                Some((descriptor, generation))
            })
            .collect()
    }
    pub(super) fn is_retired(&self) -> bool {
        self.state.borrow().retired
    }

    pub(super) fn retire(&self) {
        self.state.send_if_modified(|state| {
            if state.retired {
                return false;
            }
            state.retired = true;
            state.snapshot = None;
            if let Some(ownership) = self
                .resource_ownership
                .as_ref()
                .filter(|_| !state.resources.is_empty())
            {
                for token in state.resources.drain(..) {
                    ownership.tree.rollback_if_matches(&token);
                }
                ownership.tree.notify_source_bindings_changed();
            }
            true
        });
    }

    /// Keep a receiver parked until this exact binding has been withdrawn.
    pub(super) async fn retired(&self) {
        let mut state = self.state.subscribe();
        let _ = state.wait_for(|state| state.retired).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_mcp_provider_ipc::{prompts::McpPrompt, types::McpResource};

    fn key(provider: u64, connection: u64, scope: &str, owner: &str) -> ConnectionKey {
        ConnectionKey {
            provider_generation: provider,
            connection_generation: connection,
            scope_token: scope.to_owned(),
            owner_token: owner.to_owned(),
            server_id: "same:server".to_owned(),
        }
    }

    fn snapshot(key: &ConnectionKey, revision: u64) -> CatalogSnapshot {
        CatalogSnapshot {
            key: key.clone(),
            revision,
            status: ConnectionStatus::Ready,
            tools: Vec::new(),
            resources: Vec::new(),
            resource_templates: Vec::new(),
            prompts: Vec::new(),
            instructions: None,
        }
    }

    #[test]
    fn newer_notice_fences_old_snapshot_until_full_catalog_arrives() {
        let key = key(1, 1, "scope", "owner");
        let catalog = BindingCatalog::new(key.clone(), None);
        assert!(catalog.commit(snapshot(&key, 0)));
        assert_eq!(catalog.key(), &key);
        let previous = catalog.ready().unwrap();

        assert!(catalog.announce(&key, 5));
        assert!(!catalog.announce(&key, 4));
        assert!(!catalog.commit(snapshot(&key, 4)));
        assert!(!catalog.has_current_snapshot());
        assert!(catalog.ready().is_none());
        assert_eq!(catalog.snapshot().unwrap().revision, 0);

        let mut update = snapshot(&key, 6);
        update.resources.push(McpResource {
            uri: "file:///readme".into(),
            name: "README".into(),
            description: None,
            mime_type: None,
        });
        update.prompts.push(McpPrompt {
            name: "describe".into(),
            description: None,
            arguments: Vec::new(),
        });
        update.instructions = Some("Follow the new instructions".into());
        assert!(catalog.commit(update));
        assert!(!catalog.commit(snapshot(&key, 6)));
        assert!(catalog.has_current_snapshot());
        let committed = catalog.ready().unwrap();
        assert_eq!(committed.revision, 6);
        assert_eq!(committed.resources[0].uri, "file:///readme");
        assert_eq!(committed.prompts[0].name, "describe");
        assert_eq!(
            committed.instructions.as_deref(),
            Some("Follow the new instructions")
        );
        assert!(previous.resources.is_empty() && previous.prompts.is_empty());
    }

    #[test]
    fn resource_only_updates_invalidate_projection_without_a_tool_publication() {
        use crate::capability::ownership::{OwnershipChange, OwnershipTree};
        use crate::extension::visibility::ScopeKey;

        let tree = Arc::new(OwnershipTree::new());
        let mut events = tree.subscribe_changes();
        let key = key(3, 2, "scope", "owner");
        let catalog = BindingCatalog::new(
            key.clone(),
            Some(ResourceOwnership {
                tree,
                scope: ScopeKey::Global,
            }),
        );
        let mut first = snapshot(&key, 1);
        first.prompts.push(McpPrompt {
            name: "same:server:first".into(),
            description: None,
            arguments: Vec::new(),
        });

        assert!(catalog.commit(first.clone()));
        assert_eq!(
            events.try_recv().unwrap(),
            OwnershipChange::SourceBindingsChanged
        );
        let old = catalog.resources().pop().unwrap();
        assert_eq!(old.0.id.name, "same:server:same:server:first");
        assert!(catalog.announce(&key, 2));
        assert_eq!(
            events.try_recv().unwrap(),
            OwnershipChange::SourceBindingsChanged
        );
        assert!(catalog.resources().is_empty());
        assert!(!catalog.commit(first.clone()));
        assert!(events.try_recv().is_err());

        first.revision = 2;
        assert!(catalog.commit(first));
        assert_eq!(
            events.try_recv().unwrap(),
            OwnershipChange::SourceBindingsChanged
        );
        let new = catalog.resources().pop().unwrap();
        assert_eq!(new.0.id, old.0.id);
        assert_ne!(new.1, old.1);

        catalog.retire();
        assert_eq!(
            events.try_recv().unwrap(),
            OwnershipChange::SourceBindingsChanged
        );
        assert!(catalog.resources().is_empty());
    }

    #[tokio::test]
    async fn retired_binding_cannot_publish_or_follow_a_same_name_replacement() {
        let old = key(3, 2, "project-a", "owner-a");
        let live = key(3, 3, "project-b", "owner-b");
        let previous = Arc::new(BindingCatalog::new(old.clone(), None));
        assert!(previous.commit(snapshot(&old, 1)));
        let waiter = tokio::spawn({
            let previous = Arc::clone(&previous);
            async move { previous.retired().await }
        });
        previous.retire();
        waiter.await.unwrap();
        assert!(previous.is_retired());
        assert!(previous.snapshot().is_none());
        assert!(previous.ready().is_none());
        assert!(!previous.announce(&old, 2));
        assert!(!previous.commit(snapshot(&old, 2)));

        let replacement = BindingCatalog::new(live.clone(), None);
        for stale_key in [
            old,
            key(2, 3, "project-b", "owner-b"),
            key(3, 3, "project-a", "owner-b"),
            key(3, 3, "project-b", "owner-a"),
        ] {
            assert!(!replacement.announce(&stale_key, 10));
            assert!(!replacement.commit(snapshot(&stale_key, 10)));
        }
        assert!(replacement.commit(snapshot(&live, 1)));
        assert!(replacement.ready().is_some());
    }
}
