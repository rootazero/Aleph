//! The source-owned Browser lifecycle capability.

use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::capability::descriptor::{
    CapabilityDescriptor, CapabilityFacet, CapabilityFacets, CapabilityId, CapabilityKind,
    CapabilityRevision, ProjectionMetadata, SchemaRef,
};
use crate::capability::ownership::{LifetimeScope, OwnerRef, VisibilityScope};
use crate::capability::provider_registry::ProviderRegistration;
use crate::gateway::browser_provider::{BrowserProviderRuntime, BrowserProviderSnapshot};

pub fn browser_provider_id() -> CapabilityId {
    CapabilityId {
        namespace: "aleph/resources".into(),
        name: "browser.runtime".into(),
    }
}

#[derive(Clone)]
pub struct BrowserCapabilitySource {
    runtime: BrowserProviderRuntime,
}

impl BrowserCapabilitySource {
    pub fn new(runtime: BrowserProviderRuntime) -> Self {
        Self { runtime }
    }

    pub fn runtime(&self) -> &BrowserProviderRuntime {
        &self.runtime
    }

    pub fn snapshot(&self) -> BrowserProviderSnapshot {
        self.runtime.snapshot()
    }

    pub fn subscribe(&self) -> watch::Receiver<BrowserProviderSnapshot> {
        self.runtime.subscribe()
    }

    /// This registration carries metadata only. Authorized Browser entry points
    /// own activation and use the same provider handle for generation evidence.
    pub fn provider_registration(&self) -> ProviderRegistration {
        ProviderRegistration::new(
            CapabilityDescriptor {
                id: browser_provider_id(),
                kind: CapabilityKind::Resource,
                schema: SchemaRef {
                    version: 1,
                    fingerprint: Sha256::digest(b"aleph.browser.runtime.v1").into(),
                },
                revision: CapabilityRevision(0),
                lifetime: LifetimeScope::Runtime,
                visibility: VisibilityScope::default(),
                owner: OwnerRef::Runtime,
                services: Vec::new(),
                metadata: ProjectionMetadata::default(),
                facets: CapabilityFacets::new().with(CapabilityFacet::ProviderLifecycle),
            },
            self.runtime.provider_handle(),
        )
    }
}

impl BrowserCapabilitySource {
    /// Only the verified snapshot supplies the profile identity. The viewer
    /// never accepts a client-selected profile or a browser debugging endpoint.
    pub(crate) async fn preview(
        &self,
        tree: &aleph_protocol::worktrees::WorktreeSnapshot,
        managed: Option<(uuid::Uuid, u16)>,
        operation: aleph_protocol::browser_workspace::WorkspaceRequest,
    ) -> Result<
        aleph_protocol::browser_workspace::WorkspaceReply,
        aleph_protocol::worktrees::WorktreeError,
    > {
        self.preview_with_dispatch(tree, managed, None, operation, &mut None)
            .await
    }

    fn preview_scope(
        tree: &aleph_protocol::worktrees::WorktreeSnapshot,
    ) -> Result<[u8; 32], aleph_protocol::worktrees::WorktreeError> {
        use aleph_protocol::worktrees::WorktreeError;
        let identity = serde_json::to_vec(&(&tree.creator_id, &tree.project_id, &tree.id))
            .map_err(|_| WorktreeError::Storage)?;
        Ok(Sha256::digest(identity).into())
    }

    pub(crate) async fn preview_with_dispatch(
        &self,
        tree: &aleph_protocol::worktrees::WorktreeSnapshot,
        managed: Option<(uuid::Uuid, u16)>,
        manual_group: Option<uuid::Uuid>,
        operation: aleph_protocol::browser_workspace::WorkspaceRequest,
        provider_generation: &mut Option<u64>,
    ) -> Result<
        aleph_protocol::browser_workspace::WorkspaceReply,
        aleph_protocol::worktrees::WorktreeError,
    > {
        let managed = managed.map(|(id, port)| aleph_browser_provider_ipc::ManagedPreview {
            process_id: *id.as_bytes(),
            port,
        });
        self.runtime
            .worktree_viewer(
                aleph_browser_provider_ipc::Request::WorktreePreview {
                    scope: Self::preview_scope(tree)?,
                    manual_group: manual_group.map(|id| *id.as_bytes()),
                    managed,
                    operation,
                },
                provider_generation,
            )
            .await
    }

    pub(crate) async fn revoke_preview(
        &self,
        tree: &aleph_protocol::worktrees::WorktreeSnapshot,
        id: uuid::Uuid,
        generation: u64,
    ) -> bool {
        let Ok(scope) = Self::preview_scope(tree) else {
            return false;
        };
        self.runtime
            .revoke_worktree_preview(generation, scope, *id.as_bytes())
            .await
    }
}
