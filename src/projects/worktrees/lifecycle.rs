//! Durable creator proposals and explicit manager confirmations for persistent checkouts.
use super::*;
use crate::gateway::security::store::SecurityStore;
use crate::projects::store::worktrees::LifecycleOperation;
use aleph_protocol::worktrees::{
    LifecycleAction::{self, Archive, Merge, Remove, Restore},
    LifecycleRequest, LifecycleSummary, RemovalFailure, ReviewTicket, WorktreeReviews,
};
use std::{fs::File, future::Future};

pub(crate) trait LifecycleResources: Sync {
    #[cfg(test)]
    fn scanned(&self) -> impl Future<Output = ()> + Send {
        async {}
    }

    #[cfg(test)]
    fn removal_scanned(&self) -> impl Future<Output = ()> + Send {
        async {}
    }

    #[cfg(test)]
    fn committing(&self) {}

    fn stop(
        &self,
        tree: &WorktreeSnapshot,
    ) -> impl Future<Output = Result<(), WorktreeError>> + Send;
}

pub(crate) struct Lifecycle<'a, R> {
    service: &'a WorktreeService,
    users: &'a SecurityStore,
    resources: &'a R,
}

// Preserve Git's final shortstat (including total files) for legacy receipts too.
fn bounded_review(mut review: ReviewTicket) -> ReviewTicket {
    const LIMIT: usize = 16 * 1024;
    let stat = &mut review.changes;
    if stat.len() > LIMIT {
        let total = stat
            .lines()
            .last()
            .filter(|line| line.len() <= 256)
            .unwrap_or_default()
            .to_owned();
        stat.truncate(stat.floor_char_boundary(LIMIT - 320));
        stat.push_str("\n… [truncated]\n");
        stat.push_str(&total);
    }
    review
}

impl WorktreeService {
    // Unlike the Git lease, this lease survives a project rename or replacement.
    // Take it before any repository locks and hold it through the durable receipt.
    pub(super) async fn lifecycle_lease(
        &self,
        id: &WorktreeId,
    ) -> Result<Option<File>, WorktreeError> {
        match self.store.worktree_lock_path(id)? {
            Some(path) => git::lock(path).await.map(Some),
            None => Ok(None), // In-memory stores cannot be reopened after a crash.
        }
    }

    pub(super) fn interrupted_without_repository(
        &self,
        tree: &WorktreeSnapshot,
        lease: Option<&File>,
    ) -> Result<Option<WorktreeSnapshot>, WorktreeError> {
        if self.store.interrupted_lifecycle(tree)?.is_none() {
            return Ok(None);
        }
        lease.ok_or(WorktreeError::Conflict)?;
        self.attention(
            tree,
            "lifecycle interrupted; original repository unavailable",
        )
        .map(Some)
    }

    // The caller holds the checkout lease. Never repeat a Git mutation on restart.
    pub(super) async fn reconcile_interrupted(
        &self,
        workspace: &SelectedDirectory,
        tree: &WorktreeSnapshot,
    ) -> Result<Option<WorktreeSnapshot>, WorktreeError> {
        let Some(step) = self.store.interrupted_lifecycle(tree)? else {
            return Ok(None);
        };
        let root = &workspace.project_root;
        let _refs = git::lock_refs(tree).await?;
        let review = step.review.filter(|r| {
            step.committing
                && reviewed_checkout(r, tree)
                && r.revision.0 + 1 == tree.revision.0
                && Some(r.action) == step.action
        });
        if let Some(review) = review {
            if review.action == Merge && git::verify(root, tree, false).await.is_ok() {
                if let Ok((source, branch, target)) = heads(root, tree, Merge).await {
                    if source == review.source_commit
                        && target == source
                        && branch == review.target_branch
                    {
                        return self.transition(tree, WorktreeState::Ready, None).map(Some);
                    }
                }
            }
            if review.action == Remove
                && tree.state == WorktreeState::Removing
                && git::absent(Path::new(&tree.path))
            {
                // A missing directory alone cannot prove removal. Check registration and retained ref.
                if let Ok(list) = git::worktree_list(root).await {
                    if !list.split(|b| *b == 0).any(|line| {
                        line.strip_prefix(b"worktree ") == Some(tree.path.as_bytes())
                            || line.strip_prefix(b"branch ") == Some(tree.branch.as_bytes())
                    }) && git::checked(root, &["rev-parse", "--verify", &tree.branch])
                        .await
                        .as_ref()
                        == Ok(&review.source_commit)
                    {
                        return self
                            .transition(tree, WorktreeState::Removed, None)
                            .map(Some);
                    }
                }
            }
        }
        self.attention(
            tree,
            "lifecycle interrupted; completion could not be verified",
        )
        .map(Some)
    }

    pub(super) async fn reconcile_archived(
        &self,
        workspace: &SelectedDirectory,
        tree: &WorktreeSnapshot,
    ) -> Result<WorktreeSnapshot, WorktreeError> {
        let root = &workspace.project_root;
        if git::verify(root, tree, false).await.is_err() {
            return self.attention(tree, "archived worktree ownership or checkout changed");
        }
        if tree.state == WorktreeState::Archived {
            return Ok(tree.clone());
        }
        self.transition(tree, WorktreeState::Archived, None)
    }

    pub(crate) fn lifecycle<'a, R: LifecycleResources>(
        &'a self,
        users: &'a SecurityStore,
        resources: &'a R,
    ) -> Lifecycle<'a, R> {
        Lifecycle {
            service: self,
            users,
            resources,
        }
    }
}

impl<R: LifecycleResources> Lifecycle<'_, R> {
    fn member(&self, actor: &str, project: &ProjectId) -> Result<bool, WorktreeError> {
        let members = self
            .service
            .store
            .members(&project.0)
            .map_err(|_| WorktreeError::Storage)?;
        Ok(members.iter().any(|member| member == actor))
    }

    fn manager(&self, actor: &str, project: &ProjectId) -> Result<bool, WorktreeError> {
        authz::require_worktree_execution()?;
        if !authz::is_active_principal(self.users, actor) || !self.member(actor, project)? {
            return Err(WorktreeError::Forbidden);
        }
        let room = self.service.active_project(actor, project)?;
        Ok(authz::manageable(&room, Some(actor), Some(self.users)))
    }

    fn departed(&self, tree: &WorktreeSnapshot) -> Result<bool, WorktreeError> {
        Ok(!self.member(&tree.creator_id, &tree.project_id)?)
    }

    fn authorize(
        &self,
        op: &LifecycleOperation<'_>,
        tree: &WorktreeSnapshot,
    ) -> Result<(), WorktreeError> {
        let manager = self.manager(op.actor, &tree.project_id)?;
        let allowed = if op.ticket.is_some() {
            manager && matches!(op.action, Merge | Remove)
        } else {
            op.actor == tree.creator_id
                || (manager && matches!(op.action, Archive | Remove) && self.departed(tree)?)
        };
        allowed.then_some(()).ok_or(WorktreeError::Forbidden)
    }

    pub(crate) async fn reconcile_departed(
        &self,
        actor: &str,
        id: &WorktreeId,
    ) -> Result<LifecycleSummary, WorktreeError> {
        let service = self.service;
        let store = &service.store;
        let authorize = |tree: &WorktreeSnapshot| -> Result<(), WorktreeError> {
            if !self.manager(actor, &tree.project_id)? || !self.departed(tree)? {
                return Err(WorktreeError::Forbidden);
            }
            Ok(())
        };
        authorize(&store.worktree(id)?)?;
        let lease = service.lifecycle_lease(id).await?;
        let tree = store.worktree(id)?;
        authorize(&tree)?;
        let unavailable = |error| {
            authorize(&tree)?;
            service
                .interrupted_without_repository(&tree, lease.as_ref())?
                .map(|updated| manager_summary(&updated))
                .ok_or(error)
        };
        let workspace = match service.workspace(actor, &tree.project_id) {
            Ok(workspace)
                if git::repository(&workspace.project_root).await.as_deref()
                    == Ok(Path::new(&tree.repository)) =>
            {
                workspace
            }
            Ok(_) | Err(WorktreeError::InvalidRequest) => {
                return unavailable(WorktreeError::Conflict)
            }
            Err(WorktreeError::Forbidden) => return unavailable(WorktreeError::Forbidden),
            Err(error) => return Err(error),
        };
        let _lease =
            git::lock(Path::new(&tree.repository).join(format!("aleph-{}.lock", tree.id.0)))
                .await?;
        let check = |tree: &WorktreeSnapshot| -> Result<SelectedDirectory, WorktreeError> {
            authorize(tree)?;
            service.workspace(actor, &tree.project_id)
        };
        let (tree, creation) = store.worktree_creation(id)?;
        if check(&tree)? != workspace
            || creation.pending
            || workspace.cwd != Path::new(&creation.workspace_path)
            || git::repository(&workspace.project_root).await? != Path::new(&tree.repository)
        {
            return Err(WorktreeError::Conflict);
        }
        let updated = if tree.state == WorktreeState::Removed {
            tree
        } else if let Some(recovered) = service.reconcile_interrupted(&workspace, &tree).await? {
            recovered
        } else if creation.archived {
            service.reconcile_archived(&workspace, &tree).await?
        } else if tree.state == WorktreeState::NeedsAttention {
            git::verify(&workspace.project_root, &tree, false).await?;
            check(&tree)?;
            service.transition(&tree, WorktreeState::Ready, None)?
        } else {
            tree
        };
        check(&updated)?;
        Ok(manager_summary(&updated))
    }

    pub(crate) fn reviews(
        &self,
        actor: &str,
        project: &ProjectId,
    ) -> Result<WorktreeReviews, WorktreeError> {
        if !self.manager(actor, project)? {
            return Err(WorktreeError::Forbidden);
        }
        self.service.workspace(actor, project)?;
        let store = &self.service.store;
        let departed = store
            .departed_worktrees(project)?
            .iter()
            .map(manager_summary)
            .collect();
        let pending = store
            .pending_reviews(project, None)?
            .into_iter()
            .map(bounded_review)
            .filter(|ticket| {
                store
                    .worktree(&ticket.id)
                    .is_ok_and(|tree| self.authorize_proposal(ticket, &tree).is_ok())
            })
            .collect();
        let failures = store
            .failed_removals(project)?
            .into_iter()
            .map(|(ticket, diagnostic)| RemovalFailure {
                ticket,
                reason: removal_reason(&diagnostic).into(),
            })
            .collect();
        Ok(WorktreeReviews {
            pending,
            departed,
            failures,
            ..Default::default()
        })
    }

    pub(crate) async fn patch(
        &self,
        actor: &str,
        project: &ProjectId,
        token: &str,
        cursor: Option<usize>,
    ) -> Result<WorktreeReviews, WorktreeError> {
        let store = &self.service.store;
        let check = || -> Result<_, WorktreeError> {
            if !self.manager(actor, project)? {
                return Err(WorktreeError::Forbidden);
            }
            let ticket = store
                .pending_reviews(project, Some(token))?
                .pop()
                .filter(|r| r.action == Merge)
                .ok_or(WorktreeError::Conflict)?;
            let (tree, creation) = store.worktree_creation(&ticket.id)?;
            self.authorize_proposal(&ticket, &tree)?;
            let workspace = self.service.workspace(actor, project)?;
            if workspace.cwd != Path::new(&creation.workspace_path)
                || tree.repository != ticket.repository
                || tree.state != WorktreeState::Ready
            {
                return Err(WorktreeError::Conflict);
            }
            Ok((ticket, workspace))
        };
        let (review, workspace) = check()?;
        let root = &workspace.project_root;
        if git::repository(root).await? != Path::new(&review.repository) {
            return Err(WorktreeError::Conflict);
        }
        let page =
            changes::review_patch(root, &review.target_commit, &review.source_commit, cursor)
                .await?;
        if check()? != (review, workspace) {
            return Err(WorktreeError::Conflict);
        }
        Ok(page)
    }

    fn authorize_proposal(
        &self,
        ticket: &ReviewTicket,
        tree: &WorktreeSnapshot,
    ) -> Result<(), WorktreeError> {
        let manager = self.manager(&ticket.requested_by, &tree.project_id)?;
        if ticket.requested_by != tree.creator_id
            && !(manager && ticket.action == Remove && self.departed(tree)?)
        {
            return Err(WorktreeError::Forbidden);
        }
        self.service
            .workspace(&ticket.requested_by, &tree.project_id)?;
        Ok(())
    }

    async fn workspace(
        &self,
        op: &LifecycleOperation<'_>,
        tree: &WorktreeSnapshot,
    ) -> Result<SelectedDirectory, WorktreeError> {
        self.authorize(op, tree)?;
        let workspace = self.service.workspace(op.actor, &tree.project_id)?;
        let (_, creation) = self.service.store.worktree_creation(&tree.id)?;
        if creation.pending
            || workspace.cwd != Path::new(&creation.workspace_path)
            || git::repository(&workspace.project_root).await? != Path::new(&tree.repository)
        {
            return Err(WorktreeError::Conflict);
        }
        Ok(workspace)
    }

    async fn locked(
        &self,
        op: &LifecycleOperation<'_>,
    ) -> Result<(File, WorktreeSnapshot, SelectedDirectory), WorktreeError> {
        let tree = self.service.store.worktree(&op.request.id)?;
        self.workspace(op, &tree).await?;
        let lease =
            git::lock(Path::new(&tree.repository).join(format!("aleph-{}.lock", tree.id.0)))
                .await?;
        let tree = self.service.store.worktree(&tree.id)?;
        let workspace = self.workspace(op, &tree).await?;
        Ok((lease, tree, workspace))
    }

    pub(crate) async fn review(
        &self,
        actor: &str,
        action: LifecycleAction,
        request: &LifecycleRequest,
    ) -> Result<ReviewTicket, WorktreeError> {
        if !matches!(action, Merge | Remove) {
            return Err(WorktreeError::InvalidRequest);
        }
        let op = LifecycleOperation {
            actor,
            action,
            request,
            ticket: None,
        };
        let (_lease, tree, workspace) = self.locked(&op).await?;
        let store = &self.service.store;
        if let Some(previous) = store.lifecycle_replay(&tree.project_id, &op)? {
            return Ok(bounded_review(previous));
        }
        check_state(&op, &tree)?;
        let root = &workspace.project_root;
        let _refs = git::lock_refs(&tree).await?;
        git::verify(root, &tree, false).await?;
        let (source_commit, target_branch, target_commit) = heads(root, &tree, action).await?;
        let changes = if action == Merge {
            git::checked(
                root,
                &[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--stat",
                    &target_commit,
                    &source_commit,
                    "--",
                ],
            )
            .await?
        } else {
            match clean(Path::new(&tree.path), true).await {
                Ok(()) => "clean".into(),
                Err(reason) => removal_reason(&reason).into(),
            }
        };
        let review = bounded_review(ReviewTicket {
            ticket: uuid::Uuid::new_v4().to_string(),
            requested_by: actor.into(),
            creator_id: tree.creator_id.clone(),
            action,
            project_id: tree.project_id.clone(),
            id: tree.id.clone(),
            revision: tree.revision,
            repository: tree.repository.clone(),
            path: tree.path.clone(),
            branch: tree.branch.clone(),
            source_commit,
            target_branch,
            target_commit,
            changes,
        });
        self.workspace(&op, &tree).await?;
        store.begin_lifecycle(&tree, &op, Some(&review))?;
        Ok(review)
    }

    pub(crate) async fn apply(
        &self,
        actor: &str,
        action: LifecycleAction,
        request: &LifecycleRequest,
        ticket: Option<&str>,
    ) -> Result<LifecycleSummary, WorktreeError> {
        if matches!(action, Merge | Remove) != ticket.is_some() {
            return Err(WorktreeError::InvalidRequest);
        }
        let op = LifecycleOperation {
            actor,
            action,
            request,
            ticket,
        };
        let store = &self.service.store;
        self.authorize(&op, &store.worktree(&request.id)?)?;
        let lease = self.service.lifecycle_lease(&request.id).await?;
        let (_lease, tree, workspace) = self.locked(&op).await?;
        if let Some(previous) = store.lifecycle_replay::<LifecycleSummary>(&tree.project_id, &op)? {
            return if previous.state == WorktreeState::NeedsAttention {
                Err(WorktreeError::Conflict)
            } else {
                Ok(previous)
            };
        }
        check_state(&op, &tree)?;
        let review = if let Some(token) = ticket {
            let review = store
                .pending_reviews(&tree.project_id, Some(token))?
                .pop()
                .ok_or(WorktreeError::Conflict)?;
            if !reviewed_checkout(&review, &tree)
                || review.revision != tree.revision
                || review.action != action
                || review.creator_id != tree.creator_id
            {
                return Err(WorktreeError::Conflict);
            }
            self.authorize_proposal(&review, &tree)?;
            Some(review)
        } else {
            None
        };
        let frozen = store.begin_lifecycle(&tree, &op, None)?;
        self.service.publish(&frozen, None);
        let result = self
            .execute(&op, &frozen, &workspace, review.as_ref(), lease.as_ref())
            .await;
        let updated = store.finish_lifecycle(
            &frozen,
            &op,
            result.as_ref().copied().map_err(String::as_str),
        )?;
        self.service.publish(&updated, None);
        result
            .map(|_| LifecycleSummary::from(&updated))
            .map_err(|_| WorktreeError::Conflict)
    }

    async fn execute(
        &self,
        op: &LifecycleOperation<'_>,
        tree: &WorktreeSnapshot,
        workspace: &SelectedDirectory,
        review: Option<&ReviewTicket>,
        lease: Option<&File>,
    ) -> Result<WorktreeState, String> {
        let root = &workspace.project_root;
        let path = Path::new(&tree.path);
        if op.action != Restore {
            self.resources
                .stop(tree)
                .await
                .map_err(|_| "managed resources did not stop")?;
        }
        let _refs = git::lock_refs(tree)
            .await
            .map_err(|_| "cannot coordinate repository")?;
        git::verify(root, tree, false)
            .await
            .map_err(|_| "worktree ownership or checkout changed")?;
        if op.action == Restore {
            checkout_directory(workspace, tree).map_err(|_| "task directory unavailable")?;
        }
        if self.workspace(op, tree).await.as_ref() != Ok(workspace)
            || self.service.store.worktree(&tree.id).as_ref() != Ok(tree)
        {
            return Err("authorization or project binding changed".into());
        }
        if let Some(review) = review {
            if op.action == Merge {
                clean(path, false).await?;
                clean(root, false).await?;
                git::checked(
                    root,
                    &[
                        "merge-base",
                        "--is-ancestor",
                        &review.target_commit,
                        &review.source_commit,
                    ],
                )
                .await
                .map_err(|_| "branches diverged; review and merge manually")?;
                let records = self
                    .service
                    .store
                    .private_worktree_records(None)
                    .map_err(|_| "cannot enumerate worktrees")?;
                git::protect_checkouts(root, &review.source_commit, &records)
                    .await
                    .map_err(|_| "merge would overwrite a managed checkout")?;
            } else {
                clean(path, true).await?;
            }
            #[cfg(test)]
            self.resources.scanned().await;
            git::verify(root, tree, false)
                .await
                .map_err(|_| "checkout ownership changed")?;
            let (source, branch, target) = heads(root, tree, op.action)
                .await
                .map_err(|_| "checkout or merge target changed")?;
            if source != review.source_commit
                || branch != review.target_branch
                || target != review.target_commit
            {
                return Err("reviewed commits or branches changed".into());
            }
            if self.workspace(op, tree).await.as_ref() != Ok(workspace) {
                return Err("project binding or repository changed".into());
            }
            self.authorize_proposal(review, tree)
                .map_err(|_| "requester authorization changed")?;
            self.service
                .store
                .enter_lifecycle_commit(tree, op)
                .map_err(|_| "project binding changed")?;
            #[cfg(test)]
            self.resources.committing();
        }
        if op.action == Remove {
            let review = review.ok_or("missing review")?;
            clean(path, true).await?;
            #[cfg(test)]
            self.resources.removal_scanned().await;
            // Both principals can lose access during the scan. Keep the final checks synchronous.
            self.authorize_proposal(review, tree)
                .map_err(|_| "requester authorization changed")?;
            if self.service.workspace(op.actor, &tree.project_id).as_ref() != Ok(workspace) {
                return Err("authorization or project binding changed".into());
            }
        }
        self.authorize(op, tree)
            .map_err(|_| "authorization changed")?;
        match op.action {
            Archive => Ok(WorktreeState::Archived),
            Restore => Ok(WorktreeState::Ready),
            Merge => {
                let review = review.ok_or("missing review")?;
                git::mutate(
                    root,
                    &[
                        "merge",
                        "--ff-only",
                        "--no-squash",
                        "--no-autostash",
                        "--no-overwrite-ignore",
                        "--no-edit",
                        "--no-stat",
                        &review.source_commit,
                    ],
                    lease,
                )
                .await
                .map_err(|_| "fast-forward refused; review and merge manually")?;
                if git::checked(root, &["rev-parse", "--verify", "HEAD"])
                    .await
                    .as_ref()
                    != Ok(&review.source_commit)
                {
                    return Err("fast-forward result needs manual verification".into());
                }
                Ok(WorktreeState::Ready)
            }
            Remove => {
                let destination = git::worktree_argument(root, &tree.path);
                git::mutate(root, &["worktree", "remove", "--", destination], lease)
                    .await
                    .map_err(|_| "Git refused worktree removal")?;
                Ok(WorktreeState::Removed)
            }
        }
    }
}

fn reviewed_checkout(review: &ReviewTicket, tree: &WorktreeSnapshot) -> bool {
    review.id == tree.id
        && review.repository == tree.repository
        && review.path == tree.path
        && review.branch == tree.branch
}

fn check_state(op: &LifecycleOperation<'_>, tree: &WorktreeSnapshot) -> Result<(), WorktreeError> {
    let expected = match op.action {
        Archive | Merge => WorktreeState::Ready,
        Restore | Remove => WorktreeState::Archived,
    };
    if tree.state == expected && op.request.revision == tree.revision {
        Ok(())
    } else {
        Err(WorktreeError::Conflict)
    }
}

async fn heads(
    root: &Path,
    tree: &WorktreeSnapshot,
    action: LifecycleAction,
) -> Result<(String, Option<String>, String), WorktreeError> {
    let path = Path::new(&tree.path);
    let source = git::checked(path, &["rev-parse", "--verify", "HEAD"]).await?;
    if git::checked(path, &["symbolic-ref", "HEAD"]).await? != tree.branch {
        return Err(WorktreeError::Conflict);
    }
    let target = git::checked(root, &["rev-parse", "--verify", "HEAD"]).await?;
    let branch = git::checked(root, &["rev-parse", "--symbolic-full-name", "HEAD"]).await?;
    let branch = (branch != "HEAD").then_some(branch);
    if action == Merge && (branch.is_none() || tree.merge_target != branch) {
        return Err(WorktreeError::Conflict);
    }
    Ok((source, branch, target))
}

fn manager_summary(tree: &WorktreeSnapshot) -> LifecycleSummary {
    let mut summary = LifecycleSummary::from(tree);
    summary.diagnostic = tree
        .diagnostic
        .as_deref()
        .map(|reason| removal_reason(reason).into());
    summary
}

// Only allow fixed strings across the manager boundary. Git paths may contain arbitrary text.
fn removal_reason(reason: &str) -> &'static str {
    if reason.starts_with("checkout contains ignored files:") {
        "checkout contains ignored files"
    } else if reason.starts_with("checkout contains changes or untracked files:") {
        "checkout contains changes or untracked files"
    } else if reason.starts_with("index hides possible changes:") {
        "index hides possible changes"
    } else {
        match reason {
            "managed resources did not stop" => "managed resources did not stop",
            "Git refused worktree removal" => "Git refused worktree removal",
            "reviewed commits or branches changed" => "reviewed commits or branches changed",
            _ => "worktree safety checks incomplete",
        }
    }
}

async fn clean(path: &Path, include_ignored: bool) -> Result<(), String> {
    // Both bits suppress tracked changes in status, even with --untracked-files=all.
    let index = git::run(path, &["ls-files", "-v", "-z"])
        .await
        .map_err(|_| "cannot scan index")?;
    if !index.status.success() || !index.stderr.is_empty() {
        return Err("incomplete index scan".into());
    }
    if let Some(hidden) = index.stdout.split(|b| *b == 0).find(|row| {
        row.first()
            .is_some_and(|flag| *flag == b'S' || flag.is_ascii_lowercase())
    }) {
        return Err(format!(
            "index hides possible changes: {}",
            String::from_utf8_lossy(&hidden[..hidden.len().min(160)])
        ));
    }
    let mut args = vec![
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.untrackedCache=false",
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignore-submodules=none",
    ];
    if include_ignored {
        args.push("--ignored");
    }
    let output = git::run(path, &args)
        .await
        .map_err(|_| "cannot scan checkout")?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err("incomplete checkout scan".into());
    }
    if output.stdout.is_empty() {
        return Ok(());
    }
    let entries = output.stdout.split(|b| *b == 0);
    let ignored = entries.clone().any(|entry| entry.starts_with(b"!! "));
    let sample = entries
        .take(3)
        .map(|p| {
            String::from_utf8_lossy(p)
                .chars()
                .take(160)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(", ");
    let reason = if ignored {
        "checkout contains ignored files"
    } else {
        "checkout contains changes or untracked files"
    };
    Err(format!("{reason}: {sample}"))
}
