//! Atomic file write via temp + rename.
//!
//! On POSIX (Linux, macOS) `rename(2)` over an existing target on the same
//! filesystem is atomic — readers see either the previous complete content
//! or the new complete content, never a partial write. On Windows the
//! replacement is best-effort and may briefly be observable as a missing
//! target. The temp file is created alongside `path` so the rename never
//! crosses a filesystem boundary.
//!
//! This is intentionally not an async wrapper around
//! [`crate::utils::atomic_io::write_atomic`]. This version makes a best-effort
//! attempt to preserve an existing destination's permissions and fsyncs only
//! the staging file; the synchronous version creates a `0600` staging file on
//! Unix and additionally makes a best-effort parent-directory fsync. Unifying
//! them requires auditing callers that rely on those distinct permission and
//! durability semantics.

use crate::error::AlephError;
use std::path::Path;
use tokio::fs;
use tracing::warn;

const STAGING_PREFIX: &str = ".aleph_atomic_";
const STAGING_SUFFIX: &str = ".tmp";
const STAGING_RANDOM_LEN: usize = 6;

pub(crate) fn is_staging_name(name: &str) -> bool {
    name.strip_prefix(STAGING_PREFIX)
        .and_then(|rest| rest.strip_suffix(STAGING_SUFFIX))
        .is_some_and(|random| {
            random.len() == STAGING_RANDOM_LEN && random.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static INTERRUPT_BEFORE_RENAME: std::path::PathBuf;
}

/// Write UTF-8 `content` atomically to `path`. One-line forwarder to
/// [`atomic_write_bytes`], which holds the actual implementation and its
/// guarantees — read the doc there.
pub async fn atomic_write_file(path: &Path, content: &str) -> Result<(), AlephError> {
    atomic_write_bytes(path, content.as_bytes()).await
}

/// Write `content` atomically to `path` using a temp-file-and-rename strategy.
/// Readers either see the previous complete content or the new complete content,
/// never a half-written file.
///
/// Implementation: write to a randomly-named temp file in the same directory,
/// fsync, then rename. POSIX rename is atomic within a single filesystem,
/// so readers either see the old file or the new file but never a partial write.
///
/// When `path` already exists, its permission bits are copied onto the staging
/// file before the rename — `tempfile` creates the staging file `0600`, so
/// without this an atomic overwrite would silently strip an existing file's
/// mode (e.g. drop the executable bit from a `0755` script). A brand-new file
/// keeps the `0600` staging default.
pub async fn atomic_write_bytes(path: &Path, content: &[u8]) -> Result<(), AlephError> {
    atomic_write_bytes_with_rename_guard(path, content, ()).await
}

/// Keep a caller's mutation guard through the filesystem commit, even if the
/// awaiting task is cancelled after the rename has been scheduled.
pub(crate) async fn atomic_write_bytes_with_rename_guard<G: Send + 'static>(
    path: &Path,
    content: &[u8],
    guard: G,
) -> Result<(), AlephError> {
    let parent = path.parent().ok_or_else(|| AlephError::ConfigError {
        message: format!("Path has no parent directory: {path:?}"),
        suggestion: None,
    })?;

    let tmp = tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .rand_bytes(STAGING_RANDOM_LEN)
        .suffix(STAGING_SUFFIX)
        .tempfile_in(parent)
        .map_err(|e| AlephError::ConfigError {
            message: format!("Failed to create temp file: {e}"),
            suggestion: None,
        })?;
    let tmp_path = tmp.path().to_path_buf();

    fs::write(&tmp_path, content)
        .await
        .map_err(|e| AlephError::ConfigError {
            message: format!("Failed to write {tmp_path:?}: {e}"),
            suggestion: None,
        })?;

    publish_staged_file(path, tmp, guard).await
}

/// Sync and publish a completed file staged in the destination directory.
pub(crate) async fn publish_staged_file<G: Send + 'static>(
    path: &Path,
    tmp: tempfile::NamedTempFile,
    guard: G,
) -> Result<(), AlephError> {
    let tmp_path = tmp.path().to_path_buf();
    // Reopen with write access for the durability fsync. Windows'
    // `FlushFileBuffers` (what `sync_all` calls) requires a handle with write
    // access and fails with `ERROR_ACCESS_DENIED` (os error 5) on a read-only
    // handle; POSIX tolerates either, so a write handle is correct on both.
    let file = fs::OpenOptions::new()
        .write(true)
        .open(&tmp_path)
        .await
        .map_err(|e| AlephError::ConfigError {
            message: format!("Failed to open temp file for sync: {e}"),
            suggestion: None,
        })?;
    file.sync_all().await.map_err(|e| AlephError::ConfigError {
        message: format!("Failed to sync temp file: {e}"),
        suggestion: None,
    })?;

    // Preserve the destination's existing permissions across the rename.
    // Best-effort: a failure here must not abort an otherwise-good write,
    // but the operator deserves a warning so the file landing with the
    // wrong mode is not silently invisible.
    if let Ok(meta) = fs::metadata(path).await {
        if let Err(e) = fs::set_permissions(&tmp_path, meta.permissions()).await {
            warn!(
                target: "aleph.utils.atomic_write",
                tmp_path = %tmp_path.display(),
                error = %e,
                "atomic_write: failed to copy permissions from destination;                  temp file landed with default umask mode before rename"
            );
        }
    }

    #[cfg(test)]
    if INTERRUPT_BEFORE_RENAME
        .try_with(|target| target == path)
        .unwrap_or(false)
    {
        return Err(AlephError::ConfigError {
            message: "interrupted before atomic rename".into(),
            suggestion: None,
        });
    }
    let destination = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        std::fs::rename(tmp.path(), &destination).map_err(|e| AlephError::ConfigError {
            message: format!("Failed to rename {tmp_path:?} -> {destination:?}: {e}"),
            suggestion: None,
        })
    })
    .await
    .map_err(|e| AlephError::ConfigError {
        message: format!("Atomic rename task failed for {path:?}: {e}"),
        suggestion: None,
    })?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn atomic_write_bytes_round_trips_binary() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("a.bin");
        let payload = [0u8, 159, 146, 150, 255]; // not valid UTF-8
        atomic_write_bytes(&p, &payload).await.unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), payload);
    }

    #[tokio::test]
    async fn writes_content_atomically() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("foo.md");
        atomic_write_file(&path, "hello world").await.unwrap();
        assert_eq!(
            tokio::fs::read_to_string(&path).await.unwrap(),
            "hello world"
        );
    }

    #[tokio::test]
    async fn overwrites_existing_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("foo.md");
        tokio::fs::write(&path, "old").await.unwrap();
        atomic_write_file(&path, "new").await.unwrap();
        assert_eq!(tokio::fs::read_to_string(&path).await.unwrap(), "new");
    }

    #[tokio::test]
    async fn no_temp_files_left_on_success() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("foo.md");
        atomic_write_file(&path, "hi").await.unwrap();
        let mut entries = tokio::fs::read_dir(dir.path()).await.unwrap();
        let mut files = Vec::new();
        while let Some(entry) = entries.next_entry().await.unwrap() {
            files.push(entry.path());
        }
        assert_eq!(files.len(), 1, "only the final file should remain");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn preserves_permissions_on_overwrite() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("script.sh");
        tokio::fs::write(&path, "#!/bin/sh\necho old\n")
            .await
            .unwrap();
        // Mark the file executable, as a shell script would be.
        tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .await
            .unwrap();

        atomic_write_file(&path, "#!/bin/sh\necho new\n")
            .await
            .unwrap();

        let mode = tokio::fs::metadata(&path)
            .await
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o777,
            0o755,
            "executable bit must survive the atomic overwrite"
        );
        assert_eq!(
            tokio::fs::read_to_string(&path).await.unwrap(),
            "#!/bin/sh\necho new\n"
        );
    }
}
