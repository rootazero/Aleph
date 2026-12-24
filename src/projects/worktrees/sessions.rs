use super::*;
use crate::projects::RunDirectory;
use aleph_protocol::worktrees::{OperationId, SessionKey};
use sha2::{Digest, Sha256};

const SESSION_PREFIX: &str = "agent:main:wt-";

pub(crate) fn is_worktree_key(raw: &str) -> bool {
    raw.strip_prefix(SESSION_PREFIX)
        .is_some_and(|id| id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

// The tree UUID and original journal key survive restarts, including pre-session records.
fn session_key(id: &WorktreeId, op: &OperationId) -> SessionKey {
    let hash = Sha256::new()
        .chain_update(&id.0)
        .chain_update([0])
        .chain_update(&op.0)
        .finalize();
    SessionKey(format!("{SESSION_PREFIX}{}", hex::encode(hash)))
}

impl WorktreeService {
    pub(super) fn ready_with_session(
        &self,
        tree: WorktreeSnapshot,
        op: &OperationId,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        let first = session_key(&tree.id, op);
        let resource = WorktreeResource::Session(first.clone());
        let missing = !tree.resources.contains(&resource);
        if !missing && tree.state == WorktreeState::Ready {
            return Ok(tree);
        }
        let updated = self.store.commit_worktree_state(
            &tree,
            WorktreeState::Ready,
            None,
            missing.then_some(&first),
        )?;
        self.publish(&updated, missing.then_some(resource));
        Ok(updated)
    }

    pub async fn create_session(
        &self,
        actor: &str,
        id: &WorktreeId,
        op: &OperationId,
    ) -> Result<SessionKey, WorktreeError> {
        if op.0.trim().is_empty() {
            return Err(WorktreeError::InvalidRequest);
        }
        let tree = self.reconcile(actor, id).await?;
        if tree.state != WorktreeState::Ready {
            return Err(WorktreeError::Conflict);
        }
        let key = session_key(id, op);
        if let Some(updated) = self.store.bind_worktree_session(&tree, op, &key)? {
            self.publish(&updated, Some(WorktreeResource::Session(key.clone())));
        }
        Ok(key)
    }

    pub async fn session_root(
        &self,
        actor: &str,
        session_key: &str,
    ) -> Result<Option<RunDirectory>, WorktreeError> {
        let Some(id) = self.store.session_worktree(session_key)? else {
            if is_worktree_key(session_key) {
                return Err(WorktreeError::NotFound);
            }
            return Ok(None);
        };
        // This path also runs before read-only tools and plan handoff. Never
        // repair a checkout, publish a revision or acquire a write lease here.
        let (tree, creation) = self.store.worktree_creation(&id)?;
        authz::authorize_worktree(actor, &tree, authz::WorktreeAction::Read, &self.store)?;
        if tree.state != WorktreeState::Ready
            || creation.pending
            || !tree
                .resources
                .contains(&WorktreeResource::Session(SessionKey(session_key.into())))
        {
            return Err(WorktreeError::Conflict);
        }
        let workspace = self.workspace(actor, &tree.project_id)?;
        if workspace.cwd != Path::new(&creation.workspace_path)
            || git::repository(&workspace.project_root).await.as_deref()
                != Ok(Path::new(&tree.repository))
        {
            return Err(WorktreeError::Conflict);
        }
        // With no pending creation, verify requires the existing ownership
        // marker and cannot create it or unlock the checkout.
        git::verify(&workspace.project_root, &tree, false).await?;
        let selection = checkout_directory(&workspace, &tree)?;
        if self.workspace(actor, &tree.project_id)? != workspace
            || self.store.worktree(&id)?.revision != tree.revision
            || self.store.session_worktree(session_key)?.as_ref() != Some(&id)
        {
            return Err(WorktreeError::Conflict);
        }
        Ok(Some(RunDirectory {
            revision: tree.revision.0,
            selection,
        }))
    }
}
