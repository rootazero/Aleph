use super::*;
use crate::projects::store::worktrees::Creation;
use std::fs;
use uuid::Uuid;

fn name(title: &str, id: Uuid) -> String {
    let stem = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let stem = stem.chars().take(32).collect::<String>();
    let stem = if stem.is_empty() {
        "task"
    } else {
        stem.trim_end_matches('-')
    };
    format!("{stem}-{}", &id.to_string()[..8])
}

pub(super) fn parent(
    workspace: &SelectedDirectory,
    common: &Path,
    custom: Option<&str>,
) -> Result<PathBuf, WorktreeError> {
    let Some(path) = custom else {
        return Ok(workspace.cwd.join(".worktrees"));
    };
    let path = git::canonical(Path::new(path))?;
    if path.starts_with(common)
        || path.components().any(|component| {
            let part = component.as_os_str().to_string_lossy().to_ascii_uppercase();
            let stem = part.split('.').next().unwrap_or_default();
            part == ".GIT"
                || part.ends_with([' ', '.'])
                || matches!(stem, "CON" | "PRN" | "AUX" | "NUL")
                || (stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.as_bytes()[3].is_ascii_digit())
        })
    {
        return Err(WorktreeError::InvalidRequest);
    }
    Ok(path)
}

impl WorktreeService {
    /// `actor` comes from the authenticated Core context. `input.path` selects an
    /// existing parent directory, never the final checkout path or the task cwd.
    pub async fn create(
        &self,
        actor: &str,
        input: CreateWorktree,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        let tree = self.reserve(actor, &input).await?;
        self.reconcile(actor, &tree.id).await
    }

    pub(super) async fn reserve(
        &self,
        actor: &str,
        input: &CreateWorktree,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        authz::require_worktree_execution()?;
        let workspace = self.workspace(actor, &input.project_id)?;
        if let Some(previous) = self.store.replay_creation(actor, input)? {
            return Ok(previous);
        }
        let id = Uuid::new_v4();
        // The journal hashes the caller's request, not a mutable project default.
        let mut effective = input.clone();
        if effective.path.is_none() {
            effective.path = self
                .store
                .worktree_settings(&input.project_id)?
                .default_parent;
        }
        let request = match Self::plan(actor, &effective, &workspace, id).await {
            Ok(request) => request,
            // A concurrent winner may have created the requested branch during preflight.
            Err(error) => return self.store.replay_creation(actor, input)?.ok_or(error),
        };
        if self.workspace(actor, &input.project_id)? != workspace {
            return Err(WorktreeError::Forbidden);
        }
        self.check_private_path(actor, Path::new(&request.path))?;
        let result = self.store.reserve_creation(
            &request,
            id,
            input,
            git::text(&workspace.cwd)?,
            effective.path.is_none(),
        )?;
        Ok(result.snapshot().clone())
    }

    async fn plan(
        actor: &str,
        input: &CreateWorktree,
        workspace: &SelectedDirectory,
        id: Uuid,
    ) -> Result<Reservation, WorktreeError> {
        if input.title.trim().is_empty() || input.operation_id.0.trim().is_empty() {
            return Err(WorktreeError::InvalidRequest);
        }
        let root = &workspace.project_root;
        let common = git::repository(root).await?;
        let (base_ref, base_commit, merge_target) = git::base(root, input).await?;
        git::check_subdirectory(workspace, &base_commit).await?;
        let slug = name(&input.title, id);
        let branch = git::new_branch(
            root,
            &common,
            input.branch.as_deref().unwrap_or(&format!("task/{slug}")),
        )
        .await?;
        let parent = parent(workspace, &common, input.path.as_deref())?;
        if !git::absent(&parent) {
            git::canonical(&parent)?;
        }
        let path = parent.join(&slug);
        if !git::absent(&path) {
            return Err(WorktreeError::Conflict);
        }
        git::untracked(
            root,
            if input.path.is_none() { &parent } else { &path },
            &base_commit,
        )
        .await?;
        Ok(Reservation {
            creator_id: actor.to_owned(),
            project_id: input.project_id.clone(),
            operation_id: input.operation_id.clone(),
            title: input.title.trim().to_owned(),
            description: input.description.clone(),
            repository: git::text(&common)?.to_owned(),
            path: git::text(&path)?.to_owned(),
            branch,
            base_ref,
            base_commit,
            merge_target,
        })
    }

    pub async fn reconcile(
        &self,
        actor: &str,
        id: &WorktreeId,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        self.reconcile_existing(actor, id, true).await
    }

    pub(super) async fn reconcile_existing(
        &self,
        actor: &str,
        id: &WorktreeId,
        allow_create: bool,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        let action = if allow_create {
            authz::WorktreeAction::Reconcile
        } else {
            authz::WorktreeAction::Read
        };
        authz::authorize_worktree(actor, &self.store.worktree(id)?, action, &self.store)?;
        let lease = self.lifecycle_lease(id).await?;
        let (tree, creation) = self.store.worktree_creation(id)?;
        authz::authorize_worktree(actor, &tree, action, &self.store)?;
        let workspace = match self.bound_workspace(actor, &tree.project_id) {
            Ok(workspace) => workspace,
            Err(error @ (WorktreeError::InvalidRequest | WorktreeError::Forbidden)) => {
                // Losing the repository grant must not substitute for task authorization.
                authz::authorize_worktree(actor, &tree, action, &self.store)?;
                return self
                    .interrupted_without_repository(&tree, lease.as_ref())?
                    .ok_or(error);
            }
            Err(error) => return Err(error),
        };
        if tree.state == WorktreeState::Removed {
            return Ok(tree);
        }
        if workspace.cwd != Path::new(&creation.workspace_path)
            || git::repository(&workspace.project_root).await.as_deref()
                != Ok(Path::new(&tree.repository))
        {
            authz::authorize_worktree(actor, &tree, action, &self.store)?;
            if let Some(updated) = self.interrupted_without_repository(&tree, lease.as_ref())? {
                return Ok(updated);
            }
            return self.attention(&tree, "project binding or Git repository changed");
        }
        // One lease per tree across Core processes. Other checkouts proceed concurrently.
        let _lease =
            git::lock(Path::new(&tree.repository).join(format!("aleph-{}.lock", tree.id.0)))
                .await?;
        let (tree, creation) = self.store.worktree_creation(id)?;
        authz::authorize_worktree(actor, &tree, action, &self.store)?;
        if self.bound_workspace(actor, &tree.project_id)? != workspace {
            return Err(WorktreeError::Forbidden);
        }
        if tree.state == WorktreeState::Removed {
            return Ok(tree);
        }
        if let Some(recovered) = self.reconcile_interrupted(&workspace, &tree).await? {
            return Ok(recovered);
        }
        if creation.archived {
            return self.reconcile_archived(&workspace, &tree).await;
        }
        if !allow_create && creation.pending && git::absent(Path::new(&tree.path)) {
            return Ok(tree);
        }
        if let Err(diagnostic) = self
            .resume(&workspace, &tree, &creation, allow_create)
            .await
        {
            return self.attention(&tree, diagnostic);
        }
        authz::authorize_worktree(actor, &tree, action, &self.store)?;
        self.ready_with_session(tree, &creation.operation_id)
    }

    pub(super) fn attention(
        &self,
        tree: &WorktreeSnapshot,
        diagnostic: &str,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        if tree.state == WorktreeState::NeedsAttention
            && tree.diagnostic.as_deref() == Some(diagnostic)
        {
            return Ok(tree.clone());
        }
        self.transition(tree, WorktreeState::NeedsAttention, Some(diagnostic))
    }

    async fn resume(
        &self,
        workspace: &SelectedDirectory,
        tree: &WorktreeSnapshot,
        creation: &Creation,
        allow_create: bool,
    ) -> Result<(), &'static str> {
        let root = &workspace.project_root;
        let path = Path::new(&tree.path);
        let parent = path.parent().ok_or("invalid worktree path")?;
        if allow_create && creation.pending && git::absent(path) {
            if !git::absent(parent) || !creation.default_parent {
                git::canonical(parent).map_err(|_| "worktree parent changed")?;
            }
            git::untracked(
                root,
                if creation.default_parent {
                    parent
                } else {
                    path
                },
                &tree.base_commit,
            )
            .await
            .map_err(|_| "tracked worktree destination")?;
            if creation.default_parent {
                if parent != workspace.cwd.join(".worktrees") {
                    return Err("invalid worktree parent");
                }
                git::exclude(root, Path::new(&tree.repository), parent)
                    .await
                    .map_err(|_| "cannot exclude worktree directory")?;
                if git::absent(parent) {
                    fs::create_dir_all(parent).map_err(|_| "cannot create worktree parent")?;
                }
            } else if path.starts_with(root) {
                git::exclude(root, Path::new(&tree.repository), path)
                    .await
                    .map_err(|_| "cannot exclude custom worktree directory")?;
            }
            if self.workspace(&tree.creator_id, &tree.project_id).as_ref() != Ok(workspace)
                || git::repository(root).await.as_deref() != Ok(Path::new(&tree.repository))
            {
                return Err("project binding or Git repository changed");
            }
            git::add(root, tree)
                .await
                .map_err(|_| "cannot create worktree or branch")?;
        }
        git::verify(root, tree, creation.pending)
            .await
            .map_err(|_| "worktree ownership or checkout changed")?;
        checkout_directory(workspace, tree).map_err(|_| "task directory unavailable")?;
        Ok(())
    }
}
