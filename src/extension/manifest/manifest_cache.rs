//! Bounded cache of normalized packages and the filesystem inputs that produced them.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use lru::LruCache;

use crate::sync_primitives::Mutex;

use super::adapter::AdapterOutput;
use super::inputs::SourceObservations;

#[cfg(unix)]
fn device_and_inode(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
fn device_and_inode(_meta: &std::fs::Metadata) -> (u64, u64) {
    (0, 0)
}

// The inode change time can detect writes that restore the original mtime.
#[cfg(unix)]
fn inode_change_time(meta: &std::fs::Metadata) -> Option<SystemTime> {
    use std::os::unix::fs::MetadataExt;
    let secs = u64::try_from(meta.ctime()).ok()?;
    let nanos = u32::try_from(meta.ctime_nsec()).ok()?;
    SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::new(secs, nanos))
}

#[cfg(not(unix))]
fn inode_change_time(meta: &std::fs::Metadata) -> Option<SystemTime> {
    meta.modified().ok()
}

/// Maximum number of normalized packages cached in-process.
pub const MAX_ENTRIES: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileStamp {
    size: u64,
    mtime: Option<SystemTime>,
    ctime: Option<SystemTime>,
    dev: u64,
    ino: u64,
}

impl FileStamp {
    pub(super) fn from_metadata(meta: &std::fs::Metadata) -> Self {
        let (dev, ino) = device_and_inode(meta);
        Self {
            size: meta.len(),
            mtime: meta.modified().ok(),
            ctime: inode_change_time(meta),
            dev,
            ino,
        }
    }
}

#[derive(Debug)]
pub(super) struct CachedPackage {
    pub(super) output: AdapterOutput,
    pub(super) inputs: SourceObservations,
}

#[derive(Debug)]
pub struct ManifestCache {
    packages: Mutex<LruCache<PathBuf, Arc<CachedPackage>>>,
}

impl ManifestCache {
    #[must_use]
    pub fn new() -> Self {
        let capacity = std::num::NonZeroUsize::new(MAX_ENTRIES).expect("MAX_ENTRIES > 0");
        Self {
            packages: Mutex::new(LruCache::new(capacity)),
        }
    }

    pub(super) fn get_package(&self, dir: &Path) -> Option<Arc<CachedPackage>> {
        self.get_package_under(dir, None)
    }

    pub(super) fn get_package_under(
        &self,
        dir: &Path,
        root: Option<&Path>,
    ) -> Option<Arc<CachedPackage>> {
        let entry = self
            .packages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(dir)
            .cloned()?;
        entry.inputs.verify_under(root).ok()?;
        Some(entry)
    }

    pub(super) fn put_package(
        &self,
        dir: &Path,
        output: AdapterOutput,
        inputs: SourceObservations,
    ) -> Arc<CachedPackage> {
        let entry = Arc::new(CachedPackage { output, inputs });
        self.packages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(dir.to_path_buf(), Arc::clone(&entry));
        entry
    }

    /// Drop all normalized entries.
    pub fn clear(&self) {
        self.packages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.packages
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for ManifestCache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extension::manifest::parse_manifest_from_dir_sync_with;
    use crate::extension::types::PluginKind;
    use std::fs;

    fn plugin(dir: &Path) -> PathBuf {
        let metadata = dir.join(".claude-plugin");
        fs::create_dir_all(&metadata).unwrap();
        let manifest = metadata.join("plugin.json");
        fs::write(&manifest, r#"{"name":"one"}"#).unwrap();
        manifest
    }

    #[cfg(unix)]
    #[test]
    fn an_in_place_rewrite_with_a_restored_mtime_invalidates_the_entry() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = plugin(dir.path());
        let modified = fs::metadata(&manifest).unwrap().modified().unwrap();
        let cache = ManifestCache::new();
        let parse = || parse_manifest_from_dir_sync_with(dir.path(), Some(&cache)).unwrap();
        assert_eq!(parse().id, "one");
        fs::write(&manifest, r#"{"name":"two"}"#).unwrap();
        fs::File::options()
            .write(true)
            .open(&manifest)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert_eq!(
            fs::metadata(&manifest).unwrap().modified().unwrap(),
            modified
        );
        assert_eq!(parse().id, "two");
    }

    #[test]
    fn adding_and_removing_a_sidecar_refreshes_concurrent_reads() {
        let dir = tempfile::tempdir().unwrap();
        plugin(dir.path());
        let cache = ManifestCache::new();
        let parse = || parse_manifest_from_dir_sync_with(dir.path(), Some(&cache)).unwrap();
        assert_eq!(parse().kind, PluginKind::Static);
        let sidecar = dir.path().join(".mcp.json");
        fs::write(&sidecar, "{}").unwrap();
        std::thread::scope(|scope| {
            let first = scope.spawn(|| parse());
            assert_eq!(parse().kind, PluginKind::Mcp);
            assert_eq!(first.join().unwrap().kind, PluginKind::Mcp);
        });
        fs::remove_file(sidecar).unwrap();
        assert_eq!(parse().kind, PluginKind::Static);
        assert_eq!(cache.len(), 1);
        cache.clear();
        assert!(cache.is_empty());
    }

    #[test]
    fn evicts_the_least_recently_used_package() {
        let dir = tempfile::tempdir().unwrap();
        plugin(dir.path());
        let output = super::super::adapter::AdapterRegistry::defaults()
            .parse_dir_fresh(dir.path())
            .unwrap();
        let cache = ManifestCache::new();
        let key = |index: usize| dir.path().join(index.to_string());
        for index in 0..MAX_ENTRIES {
            cache.put_package(&key(index), output.clone(), SourceObservations::default());
        }
        assert!(cache.get_package(&key(0)).is_some());
        cache.put_package(&key(MAX_ENTRIES), output, SourceObservations::default());
        assert_eq!(cache.len(), MAX_ENTRIES);
        assert!(cache.get_package(&key(1)).is_none());
        assert!(cache.get_package(&key(0)).is_some());
    }
}
