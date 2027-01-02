//! Plugin installer — copy a plugin from the marketplace cache into the
//! installed-plugins directory.

use std::path::{Component, Path, PathBuf};

use crate::extension::manifest::adapter::AdapterOutput;
use crate::extension::validation::validate_install_candidate;
use crate::sandbox::community::CommunityRegistry;

// =============================================================================
// Public API
// =============================================================================

/// Install a plugin by copying it from `source_path` (inside a marketplace
/// cache) into `<install_dir>/<plugin_name>`.
///
/// # Errors
///
/// * `source_path` does not exist → "plugin not found, try marketplace update"
/// * destination already exists   → "already installed, uninstall first"
/// * any I/O failure during copy
///
/// # Returns
///
/// The absolute path of the newly installed plugin directory.
pub fn install_plugin_from_cache(
    source_path: &Path,
    install_dir: &Path,
    plugin_name: &str,
) -> Result<PathBuf, String> {
    install_checked(source_path, install_dir, plugin_name, |_| Ok(())).map(|(path, ())| path)
}

pub(super) fn install_checked<T>(
    source_path: &Path,
    install_dir: &Path,
    plugin_name: &str,
    check: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<(PathBuf, T), String> {
    let (prepared, verified) = prepare_install(source_path, install_dir, plugin_name, check)?;
    Ok((prepared.publish()?, verified))
}

pub(crate) struct PreparedInstall {
    _staging: tempfile::TempDir,
    install_dir: PathBuf,
    candidate: PathBuf,
    destination: PathBuf,
}

impl PreparedInstall {
    pub(crate) fn destination(&self) -> &Path {
        &self.destination
    }

    pub(crate) fn publish(self) -> Result<PathBuf, String> {
        publish_installs(&self.install_dir, &[(&self.candidate, &self.destination)])?;
        Ok(self.destination)
    }
}

pub(crate) struct InstallTarget {
    root: PathBuf,
    destination: PathBuf,
}

impl InstallTarget {
    fn new(root: &Path, name: &str) -> Result<Self, String> {
        let destination = root.join(name);
        crate::extension::ensure_plugin_destination_is_safe(root, &destination)?;
        if destination.exists() {
            return Err(format!(
                "Plugin already installed at: {}",
                destination.display()
            ));
        }
        Ok(Self {
            root: root.to_path_buf(),
            destination,
        })
    }

    pub(crate) fn from_git_or_local(source: &str, root: &Path) -> Result<Self, String> {
        let name = if Path::new(source).is_dir() {
            Path::new(source).file_name().and_then(|name| name.to_str())
        } else {
            source
                .split(['?', '#'])
                .next()
                .and_then(|url| url.trim_end_matches('/').rsplit('/').next())
        }
        .unwrap_or_default()
        .trim_end_matches(".git");
        let mut components = Path::new(name).components();
        if name.contains('\\')
            || !matches!(
                (components.next(), components.next()),
                (Some(Component::Normal(_)), None)
            )
        {
            return Err(format!(
                "Cannot derive a safe plugin directory name from source: {source}"
            ));
        }
        Self::new(root, name)
    }

    fn prepare<T>(
        self,
        populate: impl FnOnce(&Path) -> Result<(), String>,
        check: impl FnOnce(&Path) -> Result<T, String>,
    ) -> Result<(PreparedInstall, T), String> {
        let staging = new_install_staging(&self.root)?;
        let candidate = staging.path().join(
            self.destination
                .file_name()
                .expect("validated install target"),
        );
        populate(&candidate)?;
        let verified = check(&candidate)?;
        Ok((
            PreparedInstall {
                _staging: staging,
                install_dir: self.root,
                candidate,
                destination: self.destination,
            },
            verified,
        ))
    }
}

pub(crate) fn prepare_git_or_local(
    source: &str,
    target: InstallTarget,
) -> Result<(PreparedInstall, AdapterOutput), String> {
    target.prepare(
        |candidate| {
            let local = Path::new(source);
            if local.is_dir() && git2::Repository::open(local).is_err() {
                return copy_dir_recursive(local, candidate);
            }
            git2::Repository::clone(source, candidate)
                .map(|_| ())
                .map_err(|error| format!("Failed to clone repository: {error}"))
        },
        validate_install_candidate,
    )
}

/// Validate and install a Git repository or local directory on disk.
/// The caller chooses the authorized install root and handles any runtime refresh.
pub fn install_plugin_from_git_or_local(
    source: &str,
    install_root: &Path,
) -> Result<(PathBuf, AdapterOutput), String> {
    let target = InstallTarget::from_git_or_local(source, install_root)?;
    let (prepared, plugin) = prepare_git_or_local(source, target)?;
    Ok((prepared.publish()?, plugin))
}

pub(super) fn prepare_install<T>(
    source_path: &Path,
    install_dir: &Path,
    plugin_name: &str,
    check: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<(PreparedInstall, T), String> {
    // 0. Reject a destination name that could escape the install directory.
    //    `plugin_name` originates from marketplace manifests / user input, so a
    //    crafted value like `../../etc` would let `install_dir.join(...)` write
    //    outside the managed plugins directory.
    super::names::reject_unsafe_segment("plugin name", plugin_name)?;

    // 1. Validate source exists.
    if !source_path.exists() {
        return Err(format!(
            "Plugin source not found at '{}'. Try running a marketplace update first.",
            source_path.display()
        ));
    }

    InstallTarget::new(install_dir, plugin_name)?.prepare(
        |candidate| copy_dir_recursive(source_path, candidate),
        check,
    )
}

/// Update an already-installed plugin in place by atomically swapping in a fresh
/// copy from `source_path` (a marketplace cache directory).
///
/// Unlike [`install_plugin_from_cache`], the destination is *expected* to exist.
/// The swap is crash-safe: the new copy is staged in a temp dir, the existing
/// install is moved aside to a backup, the new copy is renamed into place, and
/// only then is the backup removed. If any step fails the previous install is
/// restored, so a failed update never destroys a working plugin.
///
/// The plugin's persistent data directory lives outside the install tree
/// (`~/.aleph/plugins/data/<id>/`), so it is untouched by the swap.
///
/// # Errors
///
/// * invalid `plugin_name` (path separators / `..`)
/// * `source_path` does not exist
/// * any I/O failure during staging or the swap (previous install restored)
///
/// # Returns
///
/// The absolute path of the updated plugin directory.
pub fn update_plugin_from_cache(
    source_path: &Path,
    install_dir: &Path,
    plugin_name: &str,
) -> Result<PathBuf, String> {
    update_checked(source_path, install_dir, plugin_name, |_| Ok(())).map(|(path, ())| path)
}

pub(in crate::extension) fn update_checked<T>(
    source_path: &Path,
    install_dir: &Path,
    plugin_name: &str,
    check: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<(PathBuf, T), String> {
    super::names::reject_unsafe_segment("plugin name", plugin_name)?;

    if !source_path.exists() {
        return Err(format!(
            "Plugin source not found at '{}'. Try running a marketplace update first.",
            source_path.display()
        ));
    }

    let dest = install_dir.join(plugin_name);

    let staging = new_install_staging(install_dir)?;
    let candidate = staging.path().join(plugin_name);
    copy_dir_recursive(source_path, &candidate)?;
    let verified = check(&candidate)?;
    crate::extension::ensure_plugin_destination_is_safe(install_dir, &dest)?;

    let publication = CommunityRegistry::prepare_plugins(install_dir, &[(&candidate, &dest)])?;
    // Move the current install aside so we can roll back on failure.
    // `..` is forbidden in plugin names, so a stable backup can be cleaned
    // on the next attempt without ever removing a live plugin.
    let backup = install_dir.join(format!(".bak..-{plugin_name}"));
    if backup.exists() {
        let _ = std::fs::remove_dir_all(&backup);
    }
    let had_existing = dest.exists();
    if had_existing {
        if let Err(e) = std::fs::rename(&dest, &backup) {
            return Err(format!(
                "Failed to back up existing plugin '{plugin_name}' before update: {e}"
            ));
        }
    }

    // Swap the staged copy into place. On failure, restore the backup.
    if let Err(e) = std::fs::rename(&candidate, &dest)
        .map_err(|error| error.to_string())
        .and_then(|()| {
            publication.commit().inspect_err(|_| {
                let _ = std::fs::rename(&dest, &candidate);
            })
        })
    {
        if had_existing {
            let _ = std::fs::rename(&backup, &dest);
        }
        return Err(format!(
            "Failed to finalize update of '{plugin_name}' into '{}': {e}",
            dest.display()
        ));
    }

    // Success — drop the backup.
    if had_existing {
        let _ = std::fs::remove_dir_all(&backup);
    }

    Ok((dest, verified))
}

/// A hidden parent is ignored by discovery. Each candidate keeps its final
/// directory name for convention-based adapters.
pub(crate) fn new_install_staging(install_dir: &Path) -> Result<tempfile::TempDir, String> {
    std::fs::create_dir_all(install_dir).map_err(|e| {
        format!(
            "Failed to create install directory '{}': {e}",
            install_dir.display()
        )
    })?;
    tempfile::Builder::new()
        .prefix(".aleph-install-")
        .tempdir_in(install_dir)
        .map_err(|e| format!("Failed to stage plugin in '{}': {e}", install_dir.display()))
}

pub(crate) fn publish_installs(root: &Path, installs: &[(&Path, &Path)]) -> Result<(), String> {
    for &(candidate, dest) in installs {
        crate::extension::ensure_plugin_root_within_authoritative(root, candidate)?;
        crate::extension::ensure_plugin_destination_is_safe(root, dest)?;
        if dest.exists() {
            return Err(format!("Plugin already exists at: {}", dest.display()));
        }
    }
    let publication = CommunityRegistry::prepare_plugins(root, installs)?;
    let mut published = 0;
    let result = installs
        .iter()
        .try_for_each(|&(candidate, dest)| {
            std::fs::rename(candidate, dest).map_err(|e| {
                format!("Failed to finalize install into '{}': {e}", dest.display())
            })?;
            published += 1;
            Ok::<(), String>(())
        })
        .and_then(|()| publication.commit());
    if let Err(mut error) = result {
        for &(original, installed) in installs[..published].iter().rev() {
            if let Err(rollback) = std::fs::rename(installed, original) {
                error.push_str(&format!(
                    ". Could not roll back '{}': {rollback}",
                    installed.display()
                ));
            }
        }
        return Err(error);
    }
    Ok(())
}

/// Verify the SHA-256 hash of a directory by hashing all files recursively.
/// Returns Ok(()) if hash matches or if `expected_hash` is None (no verification).
pub fn verify_plugin_integrity(
    source_path: &Path,
    expected_hash: Option<&str>,
) -> Result<(), String> {
    let Some(expected) = expected_hash else {
        return Ok(()); // No hash to verify
    };
    let actual = directory_digest(source_path)?;
    // Constant-time byte compare via the workspace security helper.
    // The expected digest is wire-stored (catalog-shipped), so the
    // timing-attack surface is small here, but using the same primitive
    // as the rest of the security crate keeps the audit story uniform.
    if !crate::security::secret_equal_bytes(actual.as_bytes(), expected.as_bytes()) {
        return Err(format!(
            "Plugin integrity check failed: expected {expected}, got {actual}"
        ));
    }
    Ok(())
}

/// SHA-256 over a directory tree: every file's repo-relative path and bytes, in
/// sorted order, `.git` excluded. Symlinks are neither hashed nor copied (see
/// `copy_dir_recursive`), so the digest covers exactly what an install writes.
///
/// Path separators are normalized to `/` so the digest a publisher computes on
/// one OS matches what a client computes on another — without that, every
/// hash-pinned install fails on Windows and only on Windows.
pub fn directory_digest(source_path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();

    // Collect and sort files for deterministic ordering. A walk error
    // (unreadable directory/entry) must FAIL the check, not be silently
    // skipped — a dropped file would let a tampered archive pass verification.
    let mut files = Vec::new();
    for entry in walkdir::WalkDir::new(source_path) {
        let entry = entry.map_err(|e| format!("Failed to walk plugin source: {e}"))?;
        if entry.file_type().is_file()
            && !entry.path().components().any(|c| c.as_os_str() == ".git")
        {
            files.push(entry);
        }
    }
    files.sort_by(|a, b| a.path().cmp(b.path()));

    for entry in files {
        // Hash the path relative to the source root so the digest is
        // reproducible across machines. A strip_prefix failure means the
        // walk escaped `source_path` — fail rather than fold an absolute
        // (host-specific) path into the hash.
        let relative = entry.path().strip_prefix(source_path).map_err(|e| {
            format!(
                "Failed to compute relative path for {}: {e}",
                entry.path().display()
            )
        })?;
        let portable = relative.to_string_lossy().replace('\\', "/");
        let content = std::fs::read(entry.path())
            .map_err(|e| format!("Failed to read {}: {}", entry.path().display(), e))?;
        // One file is one length-prefixed record. Concatenating the path and
        // the bytes without a delimiter lets two different trees hash the
        // same (`a` + `bc` == `ab` + `c`), so a changed payload could pass
        // the previous digest.
        hasher.update((portable.len() as u64).to_be_bytes());
        hasher.update(portable.as_bytes());
        hasher.update((content.len() as u64).to_be_bytes());
        hasher.update(&content);
    }

    Ok(hex::encode(hasher.finalize()))
}

// =============================================================================
// Internal helpers
// =============================================================================

/// Recursively copy `src` directory into `dst`, skipping any `.git` directories.
pub(crate) fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    let source_meta = std::fs::symlink_metadata(src)
        .map_err(|e| format!("Failed to inspect source '{}': {e}", src.display()))?;
    if source_meta.file_type().is_symlink() || !source_meta.is_dir() {
        return Err(format!(
            "Plugin source must be a real directory: '{}'",
            src.display()
        ));
    }

    std::fs::create_dir_all(dst)
        .map_err(|e| format!("Failed to create directory '{}': {e}", dst.display()))?;

    let entries = std::fs::read_dir(src)
        .map_err(|e| format!("Failed to read directory '{}': {e}", src.display()))?;

    for entry in entries {
        let entry = entry.map_err(|e| format!("Failed to read dir entry: {e}"))?;
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();

        // Skip .git directories.
        if name == ".git" {
            continue;
        }

        let src_path = entry.path();
        let dst_path = dst.join(&file_name);

        let file_type = entry
            .file_type()
            .map_err(|e| format!("Failed to get file type for '{}': {e}", src_path.display()))?;

        // Never follow symlinks from an untrusted plugin source: `fs::copy`
        // dereferences them and would copy arbitrary host files (SSH keys,
        // /etc/passwd, ...) into the installed plugin directory.
        if file_type.is_symlink() {
            tracing::warn!(
                "Skipping symlink in plugin source: '{}'",
                src_path.display()
            );
            continue;
        }

        if file_type.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else {
            std::fs::copy(&src_path, &dst_path).map_err(|e| {
                format!(
                    "Failed to copy '{}' → '{}': {e}",
                    src_path.display(),
                    dst_path.display()
                )
            })?;
        }
    }

    Ok(())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn make_plugin_dir(base: &Path) -> PathBuf {
        let plugin = base.join("my-plugin");
        fs::create_dir_all(&plugin).unwrap();
        fs::write(
            plugin.join("manifest.toml"),
            "[plugin]\nname = \"my-plugin\"",
        )
        .unwrap();
        // Nested subdir.
        let sub = plugin.join("src");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("main.py"), "print('hello')").unwrap();
        // .git dir — should be excluded.
        let git = plugin.join(".git");
        fs::create_dir_all(&git).unwrap();
        fs::write(git.join("config"), "[core]").unwrap();
        plugin
    }

    #[test]
    fn invalid_candidate_keeps_install_destination_untouched() {
        let source = TempDir::new().unwrap();
        let install_root = TempDir::new().unwrap();
        let metadata = source.path().join(".claude-plugin");
        fs::create_dir(&metadata).unwrap();
        fs::write(metadata.join("plugin.json"), "{").unwrap();

        let error =
            install_plugin_from_git_or_local(source.path().to_str().unwrap(), install_root.path())
                .unwrap_err();
        assert!(error.contains("Failed to parse manifest"), "{error}");
        assert!(fs::read_dir(install_root.path()).unwrap().next().is_none());
    }

    #[test]
    fn concurrent_prepared_installs_have_one_winner() {
        let source = TempDir::new().unwrap();
        let install_root = TempDir::new().unwrap();
        let metadata = source.path().join(".claude-plugin");
        fs::create_dir(&metadata).unwrap();
        let manifest = metadata.join("plugin.json");
        let source_path = source.path().to_str().unwrap();
        let prepare = |name: &str| {
            let bytes = format!(r#"{{"name":"{name}"}}"#);
            fs::write(&manifest, &bytes).unwrap();
            let target =
                InstallTarget::from_git_or_local(source_path, install_root.path()).unwrap();
            let (prepared, output) = prepare_git_or_local(source_path, target).unwrap();
            assert_eq!(output.plugin_id, name);
            (prepared, bytes)
        };
        let (first, first_bytes) = prepare("first");
        let (second, second_bytes) = prepare("second");
        let destination = first.destination().to_path_buf();
        let barrier = std::sync::Barrier::new(2);
        let winner_bytes = std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                barrier.wait();
                first.publish()
            });
            barrier.wait();
            let second = second.publish();
            match (first.join().unwrap(), second) {
                (Ok(_), Err(_)) => first_bytes,
                (Err(_), Ok(_)) => second_bytes,
                result => panic!("expected one successful publish: {result:?}"),
            }
        });
        assert_eq!(
            fs::read_to_string(destination.join(".claude-plugin/plugin.json")).unwrap(),
            winner_bytes
        );
        assert_eq!(fs::read_dir(install_root.path()).unwrap().count(), 1);
    }

    #[test]
    fn test_install_plugin_success() {
        let cache = TempDir::new().unwrap();
        let install_root = TempDir::new().unwrap();

        let source = make_plugin_dir(cache.path());
        let result = install_plugin_from_cache(&source, install_root.path(), "my-plugin");

        assert!(result.is_ok(), "{:?}", result.err());
        let dest = result.unwrap();
        assert!(dest.exists());
        assert!(dest.join("manifest.toml").exists());
        assert!(dest.join("src/main.py").exists());
        // .git should not have been copied.
        assert!(!dest.join(".git").exists());
    }

    #[test]
    fn test_install_plugin_source_missing() {
        let install_root = TempDir::new().unwrap();
        let result = install_plugin_from_cache(
            Path::new("/nonexistent/path/to/plugin"),
            install_root.path(),
            "ghost-plugin",
        );
        assert!(result.is_err());
        let msg = result.unwrap_err();
        assert!(msg.contains("marketplace update"), "got: {msg}");
    }

    #[test]
    fn test_install_plugin_already_installed() {
        let cache = TempDir::new().unwrap();
        let install_root = TempDir::new().unwrap();

        let source = make_plugin_dir(cache.path());

        // First install.
        install_plugin_from_cache(&source, install_root.path(), "my-plugin").unwrap();

        // Second install should fail.
        let result = install_plugin_from_cache(&source, install_root.path(), "my-plugin");
        assert!(result.is_err());
        let msg = result.unwrap_err();
        assert!(msg.contains("already installed"), "got: {msg}");
    }

    #[test]
    fn install_and_update_preserve_plugins_named_like_old_transaction_paths() {
        let cache = TempDir::new().unwrap();
        let install_root = TempDir::new().unwrap();
        let source = make_plugin_dir(cache.path());
        for name in [".tmp-install-victim", ".bak-victim"] {
            let installed = install_plugin_from_cache(&source, install_root.path(), name).unwrap();
            fs::write(installed.join("keep.txt"), name).unwrap();
        }

        install_plugin_from_cache(&source, install_root.path(), "victim").unwrap();
        update_plugin_from_cache(&source, install_root.path(), "victim").unwrap();

        for name in [".tmp-install-victim", ".bak-victim"] {
            assert_eq!(
                fs::read_to_string(install_root.path().join(name).join("keep.txt")).unwrap(),
                name
            );
        }
        assert_eq!(fs::read_dir(install_root.path()).unwrap().count(), 3);
    }

    #[test]
    fn update_cleans_stale_backup_outside_plugin_namespace() {
        let cache = TempDir::new().unwrap();
        let install_root = TempDir::new().unwrap();
        let source = make_plugin_dir(cache.path());
        install_plugin_from_cache(&source, install_root.path(), "my-plugin").unwrap();
        let backup_name = ".bak..-my-plugin";
        assert!(super::super::names::reject_unsafe_segment("plugin name", backup_name).is_err());
        let backup = install_root.path().join(backup_name);
        fs::create_dir(&backup).unwrap();
        fs::write(backup.join("stale.txt"), "previous attempt").unwrap();
        fs::write(source.join("new.txt"), "updated").unwrap();

        let dest = update_plugin_from_cache(&source, install_root.path(), "my-plugin").unwrap();

        assert_eq!(fs::read_to_string(dest.join("new.txt")).unwrap(), "updated");
        assert!(!backup.exists());
        assert_eq!(fs::read_dir(install_root.path()).unwrap().count(), 1);
    }

    #[test]
    fn directory_digest_separates_file_records_and_rejects_legacy_pins() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("main.py"), "#").unwrap();
        fs::write(tmp.path().join("payload.txt"), "\nprint(\"injected\")\n").unwrap();
        let original = directory_digest(tmp.path()).unwrap();

        use sha2::{Digest, Sha256};
        let legacy = hex::encode(Sha256::digest(
            b"main.py#payload.txt\nprint(\"injected\")\n",
        ));
        assert!(verify_plugin_integrity(tmp.path(), Some(&legacy)).is_err());
        fs::remove_file(tmp.path().join("payload.txt")).unwrap();
        fs::write(
            tmp.path().join("main.py"),
            "#payload.txt\nprint(\"injected\")\n",
        )
        .unwrap();
        assert_ne!(directory_digest(tmp.path()).unwrap(), original);
        assert!(verify_plugin_integrity(tmp.path(), Some(&original)).is_err());
    }

    #[test]
    fn test_verify_plugin_integrity_no_hash() {
        let tmp = TempDir::new().unwrap();
        // No expected hash → always passes
        assert!(verify_plugin_integrity(tmp.path(), None).is_ok());
    }

    #[test]
    fn test_verify_plugin_integrity_match() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("hello.txt"), "world").unwrap();

        // Compute the expected hash by running the same logic
        use sha2::{Digest, Sha256};
        let path = b"hello.txt";
        let content = b"world";
        let mut hasher = Sha256::new();
        hasher.update((path.len() as u64).to_be_bytes());
        hasher.update(path);
        hasher.update((content.len() as u64).to_be_bytes());
        hasher.update(content);
        let expected = hex::encode(hasher.finalize());

        assert!(verify_plugin_integrity(tmp.path(), Some(&expected)).is_ok());
    }

    /// A nested path must fold into the digest with `/` separators on every OS,
    /// or a hash computed by the publisher can never match on Windows.
    #[test]
    fn directory_digest_uses_portable_path_separators() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join("sub")).unwrap();
        fs::write(tmp.path().join("sub").join("f.txt"), "x").unwrap();

        use sha2::{Digest, Sha256};
        let path = b"sub/f.txt";
        let content = b"x";
        let mut hasher = Sha256::new();
        hasher.update((path.len() as u64).to_be_bytes());
        hasher.update(path);
        hasher.update((content.len() as u64).to_be_bytes());
        hasher.update(content);
        let expected = hex::encode(hasher.finalize());

        assert_eq!(directory_digest(tmp.path()).unwrap(), expected);
    }

    #[test]
    fn test_verify_plugin_integrity_mismatch() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("hello.txt"), "world").unwrap();

        let result = verify_plugin_integrity(tmp.path(), Some("bad_hash"));
        assert!(result.is_err());
        let msg = result.unwrap_err();
        assert!(msg.contains("integrity check failed"), "got: {msg}");
    }

    #[test]
    fn test_update_plugin_replaces_existing() {
        let cache = TempDir::new().unwrap();
        let install_root = TempDir::new().unwrap();

        // Install v1.
        let source = make_plugin_dir(cache.path());
        install_plugin_from_cache(&source, install_root.path(), "my-plugin").unwrap();

        // Build a v2 source with changed content + a new file.
        let v2 = cache.path().join("my-plugin-v2");
        fs::create_dir_all(&v2).unwrap();
        fs::write(
            v2.join("manifest.toml"),
            "[plugin]\nname = \"my-plugin\"\nversion=\"2\"",
        )
        .unwrap();
        fs::write(v2.join("NEW.txt"), "added in v2").unwrap();

        let dest = update_plugin_from_cache(&v2, install_root.path(), "my-plugin").unwrap();
        assert!(dest.join("NEW.txt").exists(), "new file should be present");
        // Old-only file (src/main.py) should be gone after a full swap.
        assert!(
            !dest.join("src/main.py").exists(),
            "stale file should be removed"
        );
        // No backup or staging residue, regardless of transaction path format.
        assert_eq!(fs::read_dir(install_root.path()).unwrap().count(), 1);
    }

    #[test]
    fn test_update_plugin_preserves_install_on_bad_source() {
        let install_root = TempDir::new().unwrap();
        let cache = TempDir::new().unwrap();

        let source = make_plugin_dir(cache.path());
        install_plugin_from_cache(&source, install_root.path(), "my-plugin").unwrap();

        // Update from a nonexistent source must fail without harming the install.
        let result = update_plugin_from_cache(
            Path::new("/nonexistent/source"),
            install_root.path(),
            "my-plugin",
        );
        assert!(result.is_err());
        // Original install still intact.
        assert!(install_root.path().join("my-plugin/manifest.toml").exists());
    }

    #[test]
    fn test_update_plugin_on_fresh_install() {
        // Updating something not yet installed should just install it.
        let cache = TempDir::new().unwrap();
        let install_root = TempDir::new().unwrap();
        let source = make_plugin_dir(cache.path());

        let dest = update_plugin_from_cache(&source, install_root.path(), "my-plugin").unwrap();
        assert!(dest.join("manifest.toml").exists());
    }

    #[test]
    fn test_copy_dir_recursive_skips_git() {
        let src_tmp = TempDir::new().unwrap();
        let dst_tmp = TempDir::new().unwrap();
        let dst = dst_tmp.path().join("copy");

        let src = src_tmp.path();
        fs::write(src.join("file.txt"), "data").unwrap();
        let git_dir = src.join(".git");
        fs::create_dir_all(&git_dir).unwrap();
        fs::write(git_dir.join("HEAD"), "ref: refs/heads/main").unwrap();

        copy_dir_recursive(src, &dst).unwrap();

        assert!(dst.join("file.txt").exists());
        assert!(!dst.join(".git").exists());
    }
}

#[cfg(test)]
mod sandbox_adapter_tests {
    use super::*;

    #[test]
    fn invalid_sandbox_adapter_is_rejected_before_publication() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("demo");
        std::fs::create_dir(&source).unwrap();
        let installed = temp.path().join("installed");
        let manifest = "[plugin]\nid='demo'\nname='Demo'\nversion='1.0.0'\n";
        std::fs::write(
            source.join("aleph.plugin.toml"),
            format!("sandbox_adapter='../escape.json'\n{manifest}"),
        )
        .unwrap();
        assert!(install_plugin_from_git_or_local(source.to_str().unwrap(), &installed).is_err());
        assert!(!installed.join("demo").exists());
        std::fs::write(source.join("aleph.plugin.toml"), manifest).unwrap();
        assert!(install_plugin_from_git_or_local(source.to_str().unwrap(), &installed).is_ok());
    }
}
