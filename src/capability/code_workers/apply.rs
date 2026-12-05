use std::path::Path;

use tokio_util::sync::CancellationToken;

use super::candidate::{git_bytes, git_oid, CandidateDiff, CandidateError, Checkout};

const STATUS_LIMIT: usize = 64 * 1024;

#[derive(Debug, thiserror::Error)]
pub(super) enum ApplyError {
    #[error(transparent)]
    Git(#[from] CandidateError),
    #[error("candidate belongs to a different repository")]
    WrongRepository,
    #[error("target HEAD differs from the candidate base")]
    Stale,
    #[error("target has staged, unstaged, or untracked changes")]
    Dirty,
    #[error("candidate patch cannot be applied to the target")]
    Conflict,
    #[error("cancelled before the candidate write began")]
    Cancelled,
    #[error("could not establish the target state after the write began")]
    Uncertain,
}

fn verify_identity(target: &Checkout, base: &Checkout) -> Result<(), ApplyError> {
    if target.repository != base.repository {
        return Err(ApplyError::WrongRepository);
    }
    if target.head != base.head {
        return Err(ApplyError::Stale);
    }
    Ok(())
}

async fn status(root: &Path) -> Result<Vec<u8>, CandidateError> {
    git_bytes(
        root,
        None,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--no-renames",
        ],
        STATUS_LIMIT,
    )
    .await
}

/// Check all effects of an earlier write against its recorded expectation.
pub(super) async fn applied(
    root: &Path,
    base: &Checkout,
    expected_tree: &str,
) -> Result<bool, ApplyError> {
    let target = Checkout::resolve(root).await?;
    verify_identity(&target, base)?;
    if git_oid(root, None, &["write-tree"]).await? != expected_tree {
        return Ok(false);
    }
    let status = status(root).await?;
    Ok(status
        .split(|&byte| byte == 0)
        .all(|entry| entry.is_empty() || entry.get(1) == Some(&b' ')))
}

/// Apply a published candidate after its receipt and checkout lock are held.
/// The caller must own this future through settlement after starting the write.
pub(super) async fn apply(
    root: &Path,
    base: &Checkout,
    candidate: &CandidateDiff,
    cancel: &CancellationToken,
) -> Result<(), ApplyError> {
    verify_identity(&Checkout::resolve(root).await?, base)?;
    if !status(root).await?.is_empty() {
        return Err(ApplyError::Dirty);
    }
    let directory = tempfile::tempdir().map_err(CandidateError::from)?;
    let path = directory.path().join("candidate.diff");
    tokio::fs::write(&path, &candidate.patch)
        .await
        .map_err(CandidateError::from)?;
    let path = path
        .to_str()
        .ok_or(CandidateError::InvalidOutput("temporary patch path"))?;
    match git_bytes(
        root,
        None,
        &["apply", "--check", "--index", "--", path],
        STATUS_LIMIT,
    )
    .await
    {
        Err(CandidateError::Git { .. }) => return Err(ApplyError::Conflict),
        result => result?,
    };
    verify_identity(&Checkout::resolve(root).await?, base)?;
    if !status(root).await?.is_empty() {
        return Err(ApplyError::Dirty);
    }
    if cancel.is_cancelled() {
        return Err(ApplyError::Cancelled);
    }
    let write = git_bytes(
        root,
        None,
        &["apply", "--index", "--binary", "--", path],
        STATUS_LIMIT,
    )
    .await;
    match (write, applied(root, base, &candidate.tree).await) {
        (_, Ok(true)) => Ok(()),
        _ => Err(ApplyError::Uncertain),
    }
}
