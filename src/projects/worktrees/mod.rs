//! Persistent project worktrees. Temporary sandbox handles never own these paths.
mod changes;
mod create;
mod git;
pub(crate) mod lifecycle;
pub(crate) mod preview;
mod sessions;
pub(crate) use sessions::is_worktree_key;
mod settings;
#[cfg(test)]
mod tests;

use super::{
    authz, resolve_directory, Project, ProjectStatus, ProjectStore, Reservation, SelectedDirectory,
};
use aleph_protocol::worktrees::{
    CreateWorktree, ProjectId, RenameWorktree, WorktreeError, WorktreeId, WorktreeResource,
    WorktreeSnapshot, WorktreeState,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub struct WorktreeService {
    store: Arc<ProjectStore>,
    reviews: changes::ReviewCache,
    events: Option<Arc<crate::gateway::event_bus::GatewayEventBus>>,
}

impl WorktreeService {
    pub fn new(store: Arc<ProjectStore>) -> Self {
        Self {
            store,
            reviews: Default::default(),
            events: None,
        }
    }

    pub(crate) fn with_events(
        mut self,
        bus: Arc<crate::gateway::event_bus::GatewayEventBus>,
    ) -> Self {
        self.events = Some(bus);
        self
    }

    fn transition(
        &self,
        tree: &WorktreeSnapshot,
        state: WorktreeState,
        diagnostic: Option<&str>,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        let updated = self.store.update_worktree_state(tree, state, diagnostic)?;
        self.publish(&updated, None);
        Ok(updated)
    }

    fn publish(&self, updated: &WorktreeSnapshot, resource: Option<WorktreeResource>) {
        use aleph_protocol::worktrees::WorktreeEvent;
        if let Some(bus) = &self.events {
            // The persisted revision is also the per-tree invalidation sequence. A gap
            // requires worktrees.get, never replay of a partial resource snapshot.
            let event = WorktreeEvent {
                worktree_id: updated.id.clone(),
                resource,
                revision: updated.revision,
                sequence: updated.revision.0,
                summary: serde_json::json!(updated.state)
                    .as_str()
                    .unwrap_or_default()
                    .into(),
            };
            let _ = bus.publish_json(&crate::gateway::event_bus::TopicEvent::new(
                aleph_protocol::worktrees::WORKTREES_CHANGED,
                serde_json::json!(event),
            ));
        }
    }

    fn workspace(
        &self,
        actor: &str,
        project: &ProjectId,
    ) -> Result<SelectedDirectory, WorktreeError> {
        if actor.trim().is_empty() || !authz::may_choose_worktree_directory() {
            return Err(WorktreeError::Forbidden);
        }
        self.bound_workspace(actor, project)
    }

    fn active_project(&self, actor: &str, project: &ProjectId) -> Result<Project, WorktreeError> {
        authz::project_for(&self.store, &project.0, Some(actor))
            .filter(|room| room.status == ProjectStatus::Active)
            .ok_or(WorktreeError::Forbidden)
    }

    fn bound_workspace(
        &self,
        actor: &str,
        project: &ProjectId,
    ) -> Result<SelectedDirectory, WorktreeError> {
        self.active_project(actor, project)?;
        let selected = verified_workspace(&self.store, actor, project)?;
        self.check_private_path(actor, &selected.cwd)?;
        Ok(selected)
    }

    /// Inspect only previously authorized checkouts. A missing pending checkout
    /// still requires an authenticated create retry before any Git add.
    pub(crate) async fn reconcile_startup(
        &self,
        users: &crate::gateway::security::store::SecurityStore,
    ) -> Result<(), WorktreeError> {
        for id in self.store.active_worktrees()? {
            let tree = self.store.worktree(&id)?;
            if !authz::is_active_principal(users, &tree.creator_id) {
                continue;
            }
            if let Err(error) = self.refresh(&tree.creator_id, &id).await {
                tracing::warn!(?error, "startup worktree check deferred");
            }
        }
        Ok(())
    }

    pub(crate) async fn refresh(
        &self,
        actor: &str,
        id: &WorktreeId,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        let tree = self.store.worktree(id)?;
        authz::authorize_worktree(actor, &tree, authz::WorktreeAction::Read, &self.store)?;
        // The lock poll and Git children are cancellable. Never advance an in-flight
        // lifecycle receipt without its lease, even if another Core holds it at startup.
        match tokio::time::timeout(
            std::time::Duration::from_secs(3),
            self.reconcile_existing(actor, id, false),
        )
        .await
        {
            Ok(result) => result,
            Err(_) => {
                const TIMEOUT: &str = "worktree check timed out; retry reconciliation";
                tracing::warn!(?id, "{TIMEOUT}");
                authz::authorize_worktree(actor, &tree, authz::WorktreeAction::Read, &self.store)?;
                if tree.state == WorktreeState::Ready {
                    self.attention(&tree, TIMEOUT)
                } else {
                    self.store.worktree(id)
                }
            }
        }
    }

    pub(crate) async fn rename(
        &self,
        actor: &str,
        input: &RenameWorktree,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        if input.title.trim().is_empty()
            || input.title.len() > 1024
            || input.operation_id.0.trim().is_empty()
        {
            return Err(WorktreeError::InvalidRequest);
        }
        let check = || {
            let tree = self.store.worktree(&input.id)?;
            authz::authorize_worktree(actor, &tree, authz::WorktreeAction::Reconcile, &self.store)?;
            self.workspace(actor, &tree.project_id)?;
            Ok::<_, WorktreeError>(tree)
        };
        check()?;
        let _lease = self.lifecycle_lease(&input.id).await?;
        let tree = check()?;
        let updated = self.store.rename_worktree(&tree, input)?;
        if updated.revision != tree.revision {
            self.publish(&updated, None);
        }
        Ok(updated)
    }

    pub async fn task_directory(
        &self,
        actor: &str,
        id: &WorktreeId,
    ) -> Result<SelectedDirectory, WorktreeError> {
        self.reconcile(actor, id).await?;
        let (tree, workspace) =
            terminal_workspace(&self.store, actor, id, authz::WorktreeAction::Terminal)?;
        self.check_private_path(actor, &workspace.cwd)?;
        checkout_directory(&workspace, &tree)
    }
}

// Delivery and existing-session operations must recheck grants without running
// Git, taking the checkout lease, or reconciling a tree on every frame.
pub(crate) fn terminal_workspace(
    store: &ProjectStore,
    actor: &str,
    id: &WorktreeId,
    action: authz::WorktreeAction,
) -> Result<(WorktreeSnapshot, SelectedDirectory), WorktreeError> {
    let (tree, creation) = store.worktree_creation(id)?;
    authz::authorize_worktree(actor, &tree, action, store)?;
    if tree.state != WorktreeState::Ready || creation.pending {
        return Err(WorktreeError::Conflict);
    }
    let workspace = verified_workspace(store, actor, &tree.project_id)?;
    if workspace.cwd != Path::new(&creation.workspace_path) {
        return Err(WorktreeError::Conflict);
    }
    Ok((tree, workspace))
}

fn verified_workspace(
    store: &ProjectStore,
    actor: &str,
    project: &ProjectId,
) -> Result<SelectedDirectory, WorktreeError> {
    let Some((path, true)) = store
        .workspace_binding(&project.0)
        .map_err(|_| WorktreeError::Storage)?
    else {
        return Err(WorktreeError::Forbidden);
    };
    let selected = resolve_directory(&path).map_err(|_| WorktreeError::InvalidRequest)?;
    if selected.cwd != path
        || !selected
            .project_root
            .join(".git")
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() || m.is_file())
    {
        return Err(WorktreeError::InvalidRequest);
    }
    if selected.cwd != selected.project_root
        && !store.authorized_workspace(actor, git::text(&selected.project_root)?)?
    {
        return Err(WorktreeError::Forbidden);
    }
    Ok(selected)
}

fn checkout_directory(
    workspace: &SelectedDirectory,
    tree: &WorktreeSnapshot,
) -> Result<SelectedDirectory, WorktreeError> {
    let relative = workspace
        .cwd
        .strip_prefix(&workspace.project_root)
        .map_err(|_| WorktreeError::InvalidRequest)?;
    let root = PathBuf::from(&tree.path);
    let cwd = root.join(relative);
    let selected = resolve_directory(&cwd).map_err(|_| WorktreeError::Conflict)?;
    if selected.cwd != cwd || selected.project_root != root {
        return Err(WorktreeError::Conflict);
    }
    Ok(selected)
}
