//! Exec-context task-locals — let exec-class tools surface per-call context to
//! the sandbox without threading it through every trait signature.
//!
//! - [`SESSION_ID`] — which session is executing. Set by
//!   `invoke_with_session_trace`; read by `WorkspaceSandbox` to pick/lazy-create
//!   the per-session workspace.
//! - [`EXEC_JUSTIFICATION`] — the model's natural-language reason for *why* a
//!   capability escalation is needed. Set by `CodeExecTool` around the
//!   `Sandbox::execute` call when the LLM passes a `justification`; read by
//!   `WorkspaceSandbox` when it formats the human approval prompt, so the
//!   approver sees WHY (not just WHAT capabilities are requested). codex
//!   `justification` / hermes `force`-with-reason parity. R8/R9: the model
//!   explains in natural language, the system merely relays — zero added
//!   judgment.
//! - [`LIVE_TAIL`] — where the platform drivers' output drain loops tee a
//!   rolling tail of the child's stdout/stderr, so a *still-running* background
//!   job can be observed instead of being a black box until it exits.
//! - [`EXEC_WORKSPACE`] — the directory THIS run is authorised to work in.
//!   Published by `run_agent_loop` from the same `override > agent workspace`
//!   fallback that feeds the prompt's `cwd=`; read by `WorkspaceSandbox` as the
//!   root of the per-session jail. It exists because the authorised value must
//!   NOT reach the sandbox through the tool's `working_dir` argument: that
//!   argument is model-writable, so a gateway-resolved path laundered through it
//!   arrives indistinguishable from a path the model made up, and the jail —
//!   written to judge model-supplied paths — then denies it.
//!
//! Every one of these is a `tokio::task_local`, which means: **the scope does
//! not cross `tokio::spawn`**. A tool that hands work to a detached task must
//! re-enter the scopes inside that task — see `bash_exec::spawn_background`,
//! which re-enters `SESSION_ID`, `LIVE_TAIL` and `EXEC_WORKSPACE` for exactly
//! this reason, and [`crate::scope::CarriedAttribution`], which carries
//! `EXEC_WORKSPACE` across the four spawn boundaries an agent run forks at
//! (background sub-agent, sync batch leg, team fan-out ×2).

use std::path::PathBuf;
use std::sync::Arc;

use tokio::task_local;

use crate::sandbox::live_tail::LiveTail;
use crate::session::service::SessionId;

/// A restriction on this invocation, never a permit to perform an effect later.
pub(crate) use crate::event::global_bus::DeliveryGuard as ShellSubmission;

task_local! {
    pub(crate) static SHELL_SUBMISSION: Option<Arc<dyn ShellSubmission>>;
    pub static SESSION_ID: SessionId;
    /// Model-supplied reason for the current escalating exec call. Only scoped
    /// when the LLM actually provided one — absence ⇒ the approval prompt stays
    /// byte-identical to its pre-justification form.
    pub static EXEC_JUSTIFICATION: String;
    /// The directory this run is authorised to execute in — the jail root
    /// [`WorkspaceSandbox`](crate::sandbox::workspace::WorkspaceSandbox) uses
    /// instead of its per-session hash directory.
    ///
    /// `Some(path)` is published run-tree-wide by `run_agent_loop`; `None` is
    /// published *explicitly* so a nested run cannot inherit an outer run's
    /// workspace, and absence (outside any run — cluster node file commands,
    /// direct callers, tests) keeps the historical `workspaces/<hash(session)>`
    /// behaviour.
    ///
    /// "Run-tree-wide" is only true because [`crate::scope::CarriedAttribution`]
    /// carries it across the spawns inside a run: a detached sub-agent that
    /// lost it did not fall back to something workable, it fell back to an
    /// empty hash directory created on first use. Note the distinction that
    /// keeps both rules intact — a nested **run** re-enters `run_agent_loop`
    /// and scopes its own value over the carried one; what the carrier crosses
    /// is one run's own tasks.
    ///
    /// Gateway-owned by construction: nothing on the model's side of the wire
    /// can write it. That is the whole point — see the module doc.
    pub static EXEC_WORKSPACE: Option<ExecWorkspace>;
    /// Rolling tail of the currently-executing child's output. Scoped by
    /// `bash`'s background spawner around the whole exec call; read by
    /// `run_child_with_drain`
    /// which tees every chunk its drain loops read into it. Absent ⇒ nothing is
    /// tee'd and the drain loops behave byte-identically to their pre-live-tail
    /// form (the foreground path, which has no one to show a partial to).
    pub static LIVE_TAIL: Arc<LiveTail>;
}

/// Returns the current session id if we're inside a `SESSION_ID.scope(...)`,
/// otherwise `None`. Outside a session scope, tools must fall back to a
/// shared "no-session" workspace (policy owned by `WorkspaceSandbox`).
#[must_use]
pub fn current_session() -> Option<SessionId> {
    // rust-doctor-disable-next-line excessive-clone
    SESSION_ID.try_with(|id| id.clone()).ok()
}

/// Returns the model-supplied justification for the current exec call, if one
/// was scoped via [`EXEC_JUSTIFICATION`]. `None` outside the scope (the common
/// case — most calls don't escalate and pass no justification).
#[must_use]
pub fn current_justification() -> Option<String> {
    // rust-doctor-disable-next-line excessive-clone
    EXEC_JUSTIFICATION.try_with(|j| j.clone()).ok()
}

/// The workspace this run is authorised to execute in, if one is in scope.
///
/// `None` means "no run published one" — the sandbox then falls back to its
/// per-session hash directory, which is the pre-existing behaviour for every
/// caller outside a gateway run.
#[must_use]
pub fn current_exec_workspace() -> Option<PathBuf> {
    EXEC_WORKSPACE
        .try_with(|workspace| {
            workspace
                .as_ref()
                .map(|binding| binding.root().to_path_buf())
        })
        .ok()
        .flatten()
}

/// A workspace selected by a trusted run producer, never by a tool command.
#[derive(Clone, Debug)]
pub enum ExecWorkspace {
    Directory(PathBuf),
    UnverifiedDirectory(PathBuf),
    OwnedWorktree(Arc<super::worktree::WorktreeHandle>),
}

impl PartialEq for ExecWorkspace {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Directory(left), Self::Directory(right))
            | (Self::UnverifiedDirectory(left), Self::UnverifiedDirectory(right)) => left == right,
            (Self::OwnedWorktree(left), Self::OwnedWorktree(right)) => Arc::ptr_eq(left, right),
            _ => false,
        }
    }
}

impl Eq for ExecWorkspace {}

impl ExecWorkspace {
    pub fn root(&self) -> &std::path::Path {
        match self {
            Self::Directory(root) | Self::UnverifiedDirectory(root) => root,
            Self::OwnedWorktree(handle) => handle.execution_root(),
        }
    }

    pub fn workspace_evidence(&self) -> crate::session::events::WorkspaceEvidence {
        use crate::session::events::WorkspaceEvidence;
        match self {
            Self::Directory(path) => WorkspaceEvidence::capture(Some(path)),
            Self::UnverifiedDirectory(_) => WorkspaceEvidence::Unverified,
            Self::OwnedWorktree(_) => WorkspaceEvidence::NoWorkspace,
        }
    }

    /// Recover trust only when the stored evidence identifies this exact path.
    pub(crate) fn restore_directory(
        path: PathBuf,
        evidence: Option<&crate::session::events::WorkspaceEvidence>,
    ) -> Self {
        use crate::session::events::WorkspaceEvidence;
        let verified = match evidence {
            Some(evidence) => {
                evidence.verified_path().ok().flatten() == path.to_str() && path.to_str().is_some()
            }
            None => path.to_str().is_some_and(|path| {
                matches!(
                    WorkspaceEvidence::legacy(Some(path)),
                    WorkspaceEvidence::Verified { .. }
                )
            }),
        };
        if verified {
            Self::Directory(path)
        } else {
            Self::UnverifiedDirectory(path)
        }
    }

    pub fn is_owned_worktree(&self) -> bool {
        matches!(self, Self::OwnedWorktree(_))
    }

    #[cfg(test)]
    pub(crate) fn worktree_fixture(root: PathBuf, source: PathBuf) -> Self {
        Self::OwnedWorktree(Arc::new(super::worktree::WorktreeHandle::fixture(
            root, source,
        )))
    }
}

/// Preserve uncertain provenance only for the exact directory selected by the caller.
pub(crate) fn directory_with_current_provenance(path: PathBuf) -> ExecWorkspace {
    match current_exec_workspace_for(Some(&path)) {
        Some(binding @ ExecWorkspace::UnverifiedDirectory(_)) => binding,
        _ => ExecWorkspace::Directory(path),
    }
}

pub(crate) fn current_exec_workspace_for(path: Option<&std::path::Path>) -> Option<ExecWorkspace> {
    let path = path?;
    EXEC_WORKSPACE
        .try_with(|workspace| {
            workspace
                .as_ref()
                .filter(|binding| binding.root().as_os_str() == path.as_os_str())
                .cloned()
        })
        .ok()
        .flatten()
}

pub fn current_exec_workspace_binding() -> Option<ExecWorkspace> {
    EXEC_WORKSPACE.try_with(Clone::clone).ok().flatten()
}

/// Run `fut` with `workspace` published as this run's authorised exec root.
///
/// Takes `Option` and always scopes, so that publishing `None` positively
/// shadows an outer run's value rather than letting it leak inward. Mirrors
/// [`crate::projects::with_project_root`] and `tools::fs_scope::with_fs_scope`,
/// the two task-locals it is published beside.
pub async fn with_exec_workspace<F>(workspace: Option<PathBuf>, fut: F) -> F::Output
where
    F: std::future::Future,
{
    with_exec_workspace_binding(workspace.map(ExecWorkspace::Directory), fut).await
}

pub async fn with_exec_workspace_binding<F>(workspace: Option<ExecWorkspace>, fut: F) -> F::Output
where
    F: std::future::Future,
{
    EXEC_WORKSPACE.scope(workspace, fut).await
}

pub(crate) fn shell_submission() -> Option<Arc<dyn ShellSubmission>> {
    SHELL_SUBMISSION.try_with(Clone::clone).ok().flatten()
}

/// Queue before taking any live guard. A turn confers no authority.
pub(crate) async fn panel_shell_turn(
    source: Option<&dyn ShellSubmission>,
    deadline: tokio::time::Instant,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Option<tokio::sync::OwnedMutexGuard<()>>, &'static str> {
    let Some(queue) = source.and_then(ShellSubmission::panel_shell_queue) else {
        return Ok(None);
    };
    let turn = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err("cancelled"),
        _ = tokio::time::sleep_until(deadline) => return Err("account busy"),
        turn = queue.clone().lock_owned() => turn,
    };
    if cancel.is_cancelled() || tokio::time::Instant::now() >= deadline {
        return Err("cancelled or expired");
    }
    Ok(Some(turn))
}

pub(crate) fn with_shell_submission<T>(send: impl FnOnce() -> T) -> Option<T> {
    match shell_submission() {
        None => Some(send()),
        Some(source) => {
            let mut result = None;
            source.submit(Box::new(|| result = Some(send())));
            result
        }
    }
}

/// The live output tail in scope for the current exec call, if any. `None` on
/// the foreground path — nobody can read a partial from a call that has not
/// returned yet, so nothing is tee'd there.
#[must_use]
pub fn current_live_tail() -> Option<Arc<LiveTail>> {
    // rust-doctor-disable-next-line excessive-clone
    LIVE_TAIL.try_with(Arc::clone).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn live_tail_visible_inside_and_cleared_after() {
        let tail = Arc::new(crate::sandbox::live_tail::LiveTail::new());
        let seen = LIVE_TAIL
            .scope(tail, async { current_live_tail().is_some() })
            .await;
        assert!(seen, "tail must be visible inside the scope");
        assert!(
            current_live_tail().is_none(),
            "tail must clear once the scope ends"
        );
    }

    /// The reason `bash_exec::spawn_background` re-enters the scope *inside*
    /// the detached task: task-locals do not cross `tokio::spawn`. If this ever
    /// starts passing with the scope only on the outside, the re-entry in
    /// `spawn_background` can be simplified — until then it is load-bearing.
    #[tokio::test]
    async fn live_tail_does_not_cross_tokio_spawn() {
        let tail = Arc::new(crate::sandbox::live_tail::LiveTail::new());
        let seen_inside_spawn = LIVE_TAIL
            .scope(tail, async {
                tokio::spawn(async { current_live_tail().is_some() })
                    .await
                    .expect("join")
            })
            .await;
        assert!(!seen_inside_spawn);
    }
}
