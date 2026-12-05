use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::utils::no_window::NoWindow;

const GIT_METADATA_LIMIT: usize = 64 * 1024;

#[derive(Debug, thiserror::Error)]
pub(super) enum CandidateError {
    #[error("could not run Git: {0}")]
    Io(#[from] std::io::Error),
    #[error("Git {command} failed: {detail}")]
    Git { command: String, detail: String },
    #[error("unexpected Git output from {0}")]
    InvalidOutput(&'static str),
    #[error("candidate Diff exceeds the {limit}-byte artifact limit")]
    Oversize { limit: usize },
}

pub(super) struct Checkout {
    pub(super) root: PathBuf,
    pub(super) repository: PathBuf,
    pub(super) head: String,
}

impl Checkout {
    pub(super) async fn resolve(path: &Path) -> Result<Self, CandidateError> {
        let root = git_path(
            path,
            &["rev-parse", "--path-format=absolute", "--show-toplevel"],
        )
        .await?;
        let repository = git_path(
            &root,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .await?;
        let head = git_oid(&root, None, &["rev-parse", "--verify", "HEAD^{commit}"]).await?;
        Ok(Self {
            root,
            repository,
            head,
        })
    }
}

pub(super) struct CandidateDiff {
    pub(super) tree: String,
    pub(super) patch: Vec<u8>,
}

/// Snapshot the worker's final checkout through an independent index.
pub(super) async fn snapshot(
    worker: &Checkout,
    base: &Checkout,
    limit: usize,
) -> Result<Option<CandidateDiff>, CandidateError> {
    if worker.repository != base.repository {
        return Err(CandidateError::InvalidOutput("worker repository identity"));
    }
    let temp = tempfile::tempdir()?;
    let index = temp.path().join("index");
    let source_index = git_path(
        &worker.root,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    )
    .await?;
    tokio::fs::copy(source_index, &index).await?;
    git_bytes(
        &worker.root,
        Some(&index),
        &["add", "-A", "--", "."],
        GIT_METADATA_LIMIT,
    )
    .await?;
    let tree = git_oid(&worker.root, Some(&index), &["write-tree"]).await?;
    let patch = git_bytes(
        &worker.root,
        Some(&index),
        &[
            "diff",
            "--cached",
            "--binary",
            "--full-index",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &base.head,
            "--",
        ],
        limit,
    )
    .await?;
    Ok((!patch.is_empty()).then_some(CandidateDiff { tree, patch }))
}

async fn git_path(root: &Path, args: &[&'static str]) -> Result<PathBuf, CandidateError> {
    let mut output = git_bytes(root, None, args, GIT_METADATA_LIMIT).await?;
    if output.pop() != Some(b'\n') || output.is_empty() {
        return Err(CandidateError::InvalidOutput(args[0]));
    }
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(output)
    };
    #[cfg(not(unix))]
    let path = OsString::from(
        String::from_utf8(output).map_err(|_| CandidateError::InvalidOutput(args[0]))?,
    );
    Ok(tokio::fs::canonicalize(path).await?)
}

pub(super) async fn git_oid(
    root: &Path,
    index: Option<&Path>,
    args: &[&str],
) -> Result<String, CandidateError> {
    let output = git_bytes(root, index, args, GIT_METADATA_LIMIT).await?;
    let text = std::str::from_utf8(&output)
        .map_err(|_| CandidateError::InvalidOutput("object ID"))?
        .trim();
    if !matches!(text.len(), 40 | 64) || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(CandidateError::InvalidOutput("object ID"));
    }
    Ok(text.to_owned())
}

pub(super) async fn git_bytes(
    root: &Path,
    index: Option<&Path>,
    args: &[&str],
    limit: usize,
) -> Result<Vec<u8>, CandidateError> {
    let mut command = Command::new("git");
    command
        .no_window()
        .arg("-C")
        .arg(root)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let mut child = command.spawn()?;
    let mut stdout = child.stdout.take().expect("piped Git stdout");
    let mut stderr = child.stderr.take().expect("piped Git stderr");
    let read_output = async {
        let mut output = Vec::new();
        (&mut stdout)
            .take(limit as u64 + 1)
            .read_to_end(&mut output)
            .await?;
        if output.len() > limit {
            return Err(if args[0] == "diff" {
                CandidateError::Oversize { limit }
            } else {
                CandidateError::InvalidOutput("metadata limit")
            });
        }
        Ok(output)
    };
    let read_errors = async {
        let mut output = Vec::new();
        (&mut stderr)
            .take(GIT_METADATA_LIMIT as u64)
            .read_to_end(&mut output)
            .await?;
        tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await?;
        Ok(output)
    };
    let (output, errors) = match tokio::try_join!(read_output, read_errors) {
        Ok(result) => result,
        Err(error) => {
            let _ = child.kill().await;
            return Err(error);
        }
    };
    if !child.wait().await?.success() {
        return Err(CandidateError::Git {
            command: args[0].to_owned(),
            detail: String::from_utf8_lossy(&errors).trim().to_owned(),
        });
    }
    Ok(output)
}

#[cfg(test)]
mod tests;
