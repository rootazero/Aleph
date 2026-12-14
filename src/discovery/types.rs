//! Type definitions for the discovery system

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Source of a discovered component
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum DiscoverySource {
    /// Aleph native global (~/.aleph/)
    #[default]
    AlephGlobal,
    /// Claude Code global (~/.claude/)
    ClaudeGlobal,
    /// Shared agents global (~/.agents/) — the cross-tool convention root.
    AgentsGlobal,
    /// Project-level (./.claude/ in project directory)
    Project,
    /// Claude Code's installed-plugin cache — the derived label for
    /// `GlobalRoot::ClaudeCache`; consumed by `PluginOrigin::classify`.
    ClaudeCache,
}

/// Which global root a global discovery came from. Every variant maps to
/// `ScopeKey::Global`; the enum exists so that mapping is written per name
/// (no wildcard) — a new root must be placed by a human, and the compiler
/// refuses to build until it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalRoot {
    /// `~/.aleph` (`DiscoverySource::AlephGlobal`).
    Aleph,
    /// `~/.claude` (`DiscoverySource::ClaudeGlobal`).
    Claude,
    /// `~/.agents` (`DiscoverySource::AgentsGlobal`) — the shared cross-tool
    /// root, read with the same compatibility semantics as the Claude root.
    Agents,
    /// `~/.claude/plugins/cache/<marketplace>/<plugin>/<version>` — Claude
    /// Code's own installed-plugin cache, read-only, discovered from
    /// `installed_plugins.json` (`DiscoverySource::ClaudeCache`).
    ClaudeCache,
}

/// Where a scan started, as the visibility key needs it. A project scope
/// carries its root by value: there is no way to say "project, root unknown".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryScope {
    Global(GlobalRoot),
    Project { root: PathBuf },
}

impl DiscoveryScope {
    /// The legacy `DiscoverySource` label, derived. Every consumer that used
    /// to read a stored `source` field reads this instead.
    #[must_use]
    pub const fn source(&self) -> DiscoverySource {
        match self {
            Self::Global(GlobalRoot::Aleph) => DiscoverySource::AlephGlobal,
            Self::Global(GlobalRoot::Claude) => DiscoverySource::ClaudeGlobal,
            Self::Global(GlobalRoot::Agents) => DiscoverySource::AgentsGlobal,
            Self::Global(GlobalRoot::ClaudeCache) => DiscoverySource::ClaudeCache,
            Self::Project { .. } => DiscoverySource::Project,
        }
    }
}

/// A directory to scan for components (scanner-internal).
#[derive(Debug, Clone)]
pub(crate) struct ScanDirectory {
    pub path: PathBuf,
    pub scope: DiscoveryScope,
    pub priority: u32,
}

impl ScanDirectory {
    #[must_use]
    pub(crate) const fn new(path: PathBuf, scope: DiscoveryScope, priority: u32) -> Self {
        Self {
            path,
            scope,
            priority,
        }
    }

    /// A project-level `.claude` / `.aleph` dir found by the upward walk. The
    /// root is the dir's parent — recorded here, at the one place that knows
    /// which walk produced it, never re-derived downstream. `None` only for
    /// a filesystem root, which the upward walk cannot produce; the caller
    /// skips such a dir rather than scanning it as global.
    #[must_use]
    pub(crate) fn project(dir: PathBuf, priority: u32) -> Option<Self> {
        let root = dir.parent()?.to_path_buf();
        Some(Self {
            path: dir,
            scope: DiscoveryScope::Project { root },
            priority,
        })
    }
}

/// A registered project's plugin parent directory, with the project it belongs to.
#[derive(Debug, Clone)]
pub struct ProjectPluginParent {
    pub project_root: PathBuf,
    /// A plugin directory within this layer, including `.aleph/plugins.local`.
    pub dir: PathBuf,
}

impl ProjectPluginParent {
    /// Canonical parents for one admitted run, independent of the recents list.
    pub(crate) fn for_layers(root: &Path, cwd: &Path) -> Vec<Self> {
        use crate::utils::paths::{
            project_layers, resolve_project_resource_dir, PROJECT_RESOURCE_DIRS,
        };
        let mut seen = std::collections::HashSet::new();
        let mut parents = Vec::new();
        for layer in project_layers(root, cwd) {
            let candidates = PROJECT_RESOURCE_DIRS
                .iter()
                .map(|name| layer.join(name).join("plugins"))
                .chain(std::iter::once(layer.join(".aleph/plugins.local")));
            for candidate in candidates {
                let Some(dir) = resolve_project_resource_dir(&layer, &candidate) else {
                    continue;
                };
                if seen.insert(dir.clone()) {
                    parents.push(Self {
                        project_root: layer.clone(),
                        dir,
                    });
                }
            }
        }
        parents
    }

    pub(crate) fn aleph_managed(root: &Path) -> [Self; 2] {
        [".aleph/plugins", ".aleph/plugins.local"].map(|path| Self {
            project_root: root.to_owned(),
            dir: root.join(path),
        })
    }
}

#[test]
fn directory_layers_plugin_parents_only_include_existing_authorized_layers() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let child = root.join("sub");
    let outer = root.join(".Claude/plugins");
    let inner = child.join(".agent/plugins");
    let local = child.join(".aleph/plugins.local");
    let sibling = root.join("other/.agents/plugins");
    for path in [&outer, &inner, &local, &sibling] {
        std::fs::create_dir_all(path).unwrap();
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&sibling, child.join(".aleph/plugins")).unwrap();
        std::os::unix::fs::symlink(child.join(".agent"), child.join(".agents")).unwrap();
    }
    let parents = ProjectPluginParent::for_layers(&root, &child);
    assert_eq!(parents.len(), 3);
    for (dir, layer) in [(&outer, &root), (&inner, &child), (&local, &child)] {
        assert!(parents
            .iter()
            .any(|p| p.project_root == *layer && p.dir == *dir));
    }
}

/// One plugin-discovery pass: the plugin roots it found, and the sources it
/// could not read.
///
/// `unreadable` is the "unknown, not none" half (ruling 5): a source listed
/// here exists but was not understood this pass (Claude Code's
/// `installed_plugins.json` unreadable or of an unknown shape, a plugin
/// parent or plugin directory that could not be listed), so the plugins it
/// would name are absent from `found` because they are UNKNOWN — not
/// because they were uninstalled. It is the same read that produced
/// `found`, never a second look at the file.
#[derive(Debug, Default)]
pub struct PluginDiscovery {
    pub found: Vec<DiscoveredPath>,
    pub unreadable: Vec<PathBuf>,
}

/// A discovered path with metadata
#[derive(Debug, Clone)]
pub struct DiscoveredPath {
    /// Full path to the discovered item
    pub path: PathBuf,
    /// Priority for conflict resolution
    pub priority: u32,
    /// Where discovery found it. The visibility key
    /// (`extension::visibility::ScopeKey::from_discovery`) is derived from
    /// this and nothing else.
    pub scope: DiscoveryScope,
}

impl DiscoveredPath {
    /// A global discovery (`~/.aleph`, `~/.claude`, or Claude Code's
    /// plugin cache).
    #[must_use]
    pub fn global(path: PathBuf, root: GlobalRoot, priority: u32) -> Self {
        Self {
            path,
            priority,
            scope: DiscoveryScope::Global(root),
        }
    }

    /// The legacy label; see [`DiscoveryScope::source`].
    #[must_use]
    pub const fn source(&self) -> DiscoverySource {
        self.scope.source()
    }
}
