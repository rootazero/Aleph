//! Where a plugin lives, and who may see it.
//!
//! Two halves of one question, deliberately in one file:
//!
//! * **install side** — [`scope_install_dir`] / [`parse_scope`]: given an
//!   install scope, which directory receives the plugin;
//! * **visibility side** — [`ScopeKey`] / [`VisibilityCtx`] / [`visible_to`]:
//!   given where a plugin was *found*, which sessions may see it.
//!
//! `visible_to` is the single predicate every capability face uses (tool
//! index, skills index, sub-agents, slash list, request-time MCP join,
//! hooks). It has exactly two shapes: `Global` is visible everywhere;
//! `Project(root)` is visible in its layer and descendants of the same
//! admitted run. A session
//! bound to no project sees `Global` only — fail-closed, and a behaviour
//! change from the union-of-all-projects discovery that preceded this round.

use crate::extension::types::PluginScope;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Best-effort canonicalisation for scope comparison. Symlinks (`/var` →
/// `/private/var`), `.`/`..` segments and trailing slashes must not make two
/// spellings of one directory look like two directories; a path that does not
/// resolve keeps its literal spelling so the comparison degrades to string
/// equality instead of panicking or decaying to `Global`.
#[must_use]
pub fn canonical_root(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

/// Where a registry row was discovered, as the visibility predicate sees it.
///
/// `Project(root)` is produced only for `<project>/.claude/…` and
/// `<project>/.aleph/plugins{,.local}/…` (see [`ScopeKey::from_discovery`]);
/// every other origin — `~/.aleph`, `~/.claude`, bundled, marketplace cache,
/// Claude Code's plugin cache (`ClaudeCache`, `user`-scope installs only) —
/// is `Global`.
///
/// Persisted keys are canonical by construction (every producer goes through
/// [`ScopeKey::project`]); nothing deserialises a `ScopeKey` — or a
/// `PluginRecord` / `HookConfig` carrying one — from storage or the wire
/// today, so the `Deserialize` derive has no reader. The first reader must
/// canonicalise on the way in, because serde will not.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScopeKey {
    Global,
    /// Canonicalised project root. Construct through [`ScopeKey::project`] so
    /// the canonicalisation happens exactly once, on the way in.
    Project(PathBuf),
}

impl ScopeKey {
    pub(crate) const fn kind_label(&self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project(_) => "project",
        }
    }

    /// The only way to build a `Project` key: canonicalises the root.
    #[must_use]
    pub fn project(root: &Path) -> Self {
        Self::Project(canonical_root(root))
    }

    /// Derive the key from where discovery found the item. `Project(root)`
    /// for a project scope (the scanner recorded the root when it produced
    /// the scan dir — `<root>/.claude`, `<root>/.aleph`, or a registered
    /// project's `.aleph/plugins{,.local}`); `Global` for every global root,
    /// each named — no wildcard, so a new root must be placed here by hand.
    #[must_use]
    pub fn from_discovery(d: &crate::discovery::DiscoveredPath) -> Self {
        use crate::discovery::{DiscoveryScope, GlobalRoot};
        match &d.scope {
            DiscoveryScope::Project { root } => Self::project(root),
            // Claude Code's cache and the shared agents root are per-user
            // trees with no project; joined here by name, not by `_`.
            DiscoveryScope::Global(
                GlobalRoot::Aleph
                | GlobalRoot::Claude
                | GlobalRoot::Agents
                | GlobalRoot::ClaudeCache,
            ) => Self::Global,
        }
    }
}

/// Exact identity of a discovered plugin across control and runtime state.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PluginInstanceKey {
    pub(crate) scope: ScopeKey,
    pub(crate) plugin_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PluginToolIdentity {
    pub(crate) instance: PluginInstanceKey,
    pub(crate) logical_name: String,
}

/// Installed project packages, including winners without active contributions.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct PluginPackageVisibility {
    projects_by_package: std::collections::HashMap<String, std::collections::HashSet<PathBuf>>,
}

impl PluginPackageVisibility {
    pub(crate) fn insert(&mut self, instance: &PluginInstanceKey) {
        if let ScopeKey::Project(root) = &instance.scope {
            self.projects_by_package
                .entry(instance.plugin_id.clone())
                .or_default()
                .insert(root.clone());
        }
    }

    pub(crate) fn has_project(&self, plugin_id: &str, root: &Path) -> bool {
        self.projects_by_package
            .get(plugin_id)
            .is_some_and(|roots| roots.contains(root))
    }

    pub(crate) fn remove(&mut self, instance: &PluginInstanceKey) -> bool {
        let ScopeKey::Project(root) = &instance.scope else {
            return false;
        };
        let std::collections::hash_map::Entry::Occupied(mut package) =
            self.projects_by_package.entry(instance.plugin_id.clone())
        else {
            return false;
        };
        let removed = package.get_mut().remove(root);
        if package.get().is_empty() {
            package.remove();
        }
        removed
    }

    pub(crate) fn nearest<'a>(&self, plugin_id: &str, ctx: &'a VisibilityCtx) -> Option<&'a Path> {
        let roots = self.projects_by_package.get(plugin_id)?;
        ctx.layers().find(|root| roots.contains(*root))
    }

    pub(crate) fn allows(&self, scope: &ScopeKey, plugin_id: &str, ctx: &VisibilityCtx) -> bool {
        let id = PluginInstanceKey::runtime_group(plugin_id);
        match self.nearest(id, ctx) {
            Some(winner) => matches!(scope, ScopeKey::Project(root) if root == winner),
            None => visible_to(scope, ctx),
        }
    }
}

pub(crate) fn plugin_tool_owner_order(
    a_scope: Option<&ScopeKey>,
    a_id: &str,
    b_scope: Option<&ScopeKey>,
    b_id: &str,
) -> std::cmp::Ordering {
    matches!(b_scope, Some(ScopeKey::Project(_)))
        .cmp(&matches!(a_scope, Some(ScopeKey::Project(_))))
        .then_with(|| a_id.cmp(b_id))
}

impl PluginInstanceKey {
    pub(crate) fn new(scope: ScopeKey, plugin_id: String) -> Self {
        Self { scope, plugin_id }
    }

    pub(crate) fn global(plugin_id: &str) -> Self {
        Self::new(ScopeKey::Global, plugin_id.to_owned())
    }

    pub(crate) fn selector(&self) -> String {
        use sha2::{Digest, Sha256};

        let ScopeKey::Project(root) = &self.scope else {
            return format!("g:{}", self.plugin_id);
        };
        #[cfg(windows)]
        let path: Vec<u8> = {
            use std::os::windows::ffi::OsStrExt;
            root.as_os_str()
                .encode_wide()
                .flat_map(u16::to_le_bytes)
                .collect()
        };
        #[cfg(not(windows))]
        let path = root.as_os_str().as_encoded_bytes();

        let mut hash = Sha256::new();
        hash.update(b"aleph/plugin-instance/v1\0");
        hash.update((path.len() as u64).to_le_bytes());
        hash.update(path);
        hash.update((self.plugin_id.len() as u64).to_le_bytes());
        hash.update(self.plugin_id.as_bytes());
        format!("p:{}", hex::encode(hash.finalize()))
    }

    /// Existing runtime maps accept string keys. The project prefix is
    /// outside the validated logical plugin ID grammar and contains no colon.
    pub(crate) fn runtime_key(&self) -> String {
        let key = self.preference_key();
        match &self.scope {
            ScopeKey::Global => key,
            ScopeKey::Project(_) => format!("p_{}_{}", &key[2..], self.plugin_id),
        }
    }

    /// Logical group for the existing registry's exact runtime lookup.
    pub(crate) fn runtime_group(runtime_key: &str) -> &str {
        Self::project_runtime_group(runtime_key).unwrap_or(runtime_key)
    }

    pub(super) fn project_runtime_group(runtime_key: &str) -> Option<&str> {
        let (digest, id) = runtime_key.strip_prefix("p_")?.split_once('_')?;
        (digest.len() == 64
            && digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            && super::manifest::validate_plugin_id(id).is_ok())
        .then_some(id)
    }

    /// Exact runtime IDs may be used inside the authorized project that owns them.
    pub(crate) fn runtime_key_allowed(runtime_key: &str, ctx: &VisibilityCtx) -> bool {
        if !runtime_key.starts_with("p_") {
            return true;
        }
        let Some(id) = Self::project_runtime_group(runtime_key) else {
            return false;
        };
        ctx.layers().any(|root| {
            Self::new(ScopeKey::Project(root.to_owned()), id.to_owned()).runtime_key()
                == runtime_key
        })
    }

    /// The canonical tool provider name for this exact package instance.
    pub(crate) fn tool_provider_name(&self, logical_name: &str) -> String {
        use sha2::{Digest, Sha256};

        if self.scope == ScopeKey::Global {
            return logical_name.to_owned();
        }
        let selector = self.selector();
        let mut hash = Sha256::new();
        hash.update(b"aleph/plugin-registration/v1\0");
        for field in [selector.as_str(), "tool", logical_name] {
            hash.update((field.len() as u64).to_le_bytes());
            hash.update(field.as_bytes());
        }
        let digest = hex::encode(hash.finalize());
        format!("p_{}", &digest[..62])
    }

    pub(crate) fn preference_key(&self) -> String {
        match self.scope {
            ScopeKey::Global => self.plugin_id.clone(),
            ScopeKey::Project(_) => self.selector(),
        }
    }
}

/// What the requesting session is bound to. `None` = no project (a Panel
/// session that never entered a project, or a run whose `workspace_override`
/// is unset AND whose daemon has no readable CWD).
#[derive(Clone, Debug, Default)]
pub struct VisibilityCtx {
    pub project_root: Option<PathBuf>,
}

impl VisibilityCtx {
    /// Only the matching run can authorize ancestors. Legacy and RPC contexts
    /// retain their exact scope, including when the daemon runs inside Git.
    fn layers(&self) -> impl Iterator<Item = &Path> {
        let selection = crate::projects::current_directory().map(|run| run.selection);
        self.project_root.iter().flat_map(move |cwd| {
            let root = selection
                .as_ref()
                .filter(|s| s.cwd == *cwd)
                .map_or(cwd, |s| &s.project_root);
            let depth = cwd
                .strip_prefix(root)
                .map_or(0, |relative| relative.components().count() + 1);
            cwd.ancestors().take(depth)
        })
    }
    /// The one derivation of "which project is this session in".
    ///
    /// `root` is `RunRequest.workspace_override`, however it reached the
    /// caller: the run-loop task-local ([`Self::for_session`]), the request
    /// field before the run exists (slash resolution), or an RPC parameter
    /// (`commands.list`). `None` falls back to the daemon CWD — plain-server
    /// mode, where the operator launched Aleph *inside* the project. That is
    /// the rule the hook executor's `project_scope_allows` has applied since
    /// project mode shipped; it is not widened here. In App mode the CWD is
    /// meaningless and holds no `.aleph/plugins`, so the fallback resolves to
    /// "Global only" there, which is the fail-closed answer.
    #[must_use]
    pub fn from_project_root(root: Option<PathBuf>) -> Self {
        let effective = root.or_else(|| std::env::current_dir().ok());
        Self {
            project_root: effective.map(|p| canonical_root(&p)),
        }
    }

    /// Scope inherited from an authorized run. Sessionless callers are global.
    #[must_use]
    pub(crate) fn for_authorized_run() -> Self {
        Self {
            project_root: crate::projects::current_project_root().map(|root| canonical_root(&root)),
        }
    }

    /// [`Self::from_project_root`] fed from the run-loop task-local
    /// (`crate::projects::current_project_root`, published by
    /// `run_loop/mod.rs` from the request's `workspace_override`). Only
    /// meaningful inside a run; callers outside one must use
    /// `from_project_root` with the request's own field.
    #[must_use]
    pub fn for_session() -> Self {
        Self::from_project_root(crate::projects::current_project_root())
    }
}

/// Global packages are visible everywhere. Project packages need a matching layer.
#[must_use]
pub fn visible_to(key: &ScopeKey, ctx: &VisibilityCtx) -> bool {
    match key {
        ScopeKey::Global => true,
        ScopeKey::Project(root) => ctx.layers().any(|layer| layer == root),
    }
}

/// Resolve the plugin install directory for a given scope
pub fn scope_install_dir(
    scope: PluginScope,
    project_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    let dir = match scope {
        PluginScope::User => {
            let home = crate::discovery::aleph_home_dir()
                .map_err(|e| format!("Cannot resolve home dir: {e}"))?;
            return Ok(home.join("plugins/installed"));
        }
        PluginScope::Project => ".aleph/plugins",
        PluginScope::Local => ".aleph/plugins.local",
    };
    let missing_project = match scope {
        PluginScope::Local => "Local scope requires a project directory",
        _ => "Project scope requires a project directory",
    };
    let project = project_dir.ok_or(missing_project)?;
    let destination = project.join(dir);
    crate::extension::ensure_plugin_destination_is_safe(project, &destination)?;
    Ok(destination)
}

/// The shape shared by every "list" face: items that no plugin owns pass;
/// an owned item passes iff its owner is visible. `owner_of` names the owner
/// (a `SkillSource::Plugin` id, a catalog row's `plugin_id`); `visible` is
/// `ExtensionManager::plugin_visible` in production.
#[must_use]
pub fn retain_visible_owned<T>(
    items: Vec<T>,
    ctx: &VisibilityCtx,
    owner_of: impl Fn(&T) -> Option<&str>,
    visible: impl Fn(&str, &VisibilityCtx) -> bool,
) -> Vec<T> {
    items
        .into_iter()
        .filter(|item| owner_of(item).is_none_or(|owner| visible(owner, ctx)))
        .collect()
}

/// Face ②a: the `<available_skills>` index. Non-plugin skills pass through;
/// a plugin skill is kept only when the registry can name its plugin AND
/// the selected package is visible to the requesting session.
#[must_use]
pub fn retain_visible_plugin_skills(
    manifests: Vec<crate::domain::skill::SkillManifest>,
    ctx: &VisibilityCtx,
    visible: impl Fn(&str, &VisibilityCtx) -> bool,
) -> Vec<crate::domain::skill::SkillManifest> {
    retain_visible_owned(
        manifests,
        ctx,
        |m| match m.source() {
            crate::domain::skill::SkillSource::Plugin(id) => Some(id.as_str()),
            _ => None,
        },
        visible,
    )
}

/// Face ④: the owner of a catalog row, if a plugin registered it — the one
/// derivation both slash faces read (the list filter below, and
/// `CommandParser::parse_async`'s `owning_plugin`, which the dispatch gate
/// [`slash_owner_admits`] judges). A plugin-declared MCP server's tools are
/// owned through the same codec the run loop's MCP join (face ⑤) decodes.
pub(crate) fn catalog_owner(tool: &crate::tool_metadata::UnifiedTool) -> Option<&str> {
    match &tool.source {
        crate::tool_metadata::ToolSource::Plugin { plugin_id } => Some(plugin_id.as_str()),
        crate::tool_metadata::ToolSource::Skill { plugin_id, .. } => plugin_id.as_deref(),
        crate::tool_metadata::ToolSource::Mcp { server } => {
            crate::extension::mcp_config::owning_plugin_of_server_id(server)
        }
        _ => None,
    }
}

/// Face ④ (list): keep every row that no plugin owns, and an owned row only
/// when `visible(owner, ctx)`. `visible` is `ExtensionManager::plugin_visible`
/// in production; a closure in tests.
#[must_use]
pub fn retain_visible_owned_commands(
    tools: Vec<crate::tool_metadata::UnifiedTool>,
    ctx: &VisibilityCtx,
    visible: impl Fn(&str, &VisibilityCtx) -> bool,
) -> Vec<crate::tool_metadata::UnifiedTool> {
    retain_visible_owned(tools, ctx, catalog_owner, visible)
}

/// The production owner predicate every slash face hands to the filters
/// above: the installed `ExtensionManager`'s `plugin_visible`, or "not
/// visible" when no manager is installed — an unknown owner is refused,
/// never admitted (fail-closed, as `plugin_visible` documents).
///
/// Exists only because three faces spell the same closure: `commands.list`
/// (`tool_catalog_init.rs`, the bin crate — hence `pub`; `try_extension_manager`
/// and `plugin_visible` are already `pub`, so nothing widens), the fast
/// path's `slash_owner_admits` (`execution_engine/slash_command.rs`) and
/// `/help`'s `render_command_help` (`inbound_router/command_handler.rs`). A
/// fourth face calls this rather than re-spelling it; tests pass their own
/// closures. The body is `owner_visible_via` on the process global.
pub fn manager_backed_owner_visible() -> impl Fn(&str, &VisibilityCtx) -> bool {
    |owner: &str, ctx: &VisibilityCtx| {
        owner_visible_via(
            crate::extension::try_extension_manager().map(|m| m.as_ref()),
            owner,
            ctx,
        )
    }
}

/// The one spelling of "may `ctx` see this owner": no manager ⇒ no, else
/// `plugin_visible`. [`manager_backed_owner_visible`] hands it the process
/// global; the run loop's MCP join (face ⑤) hands it the manager
/// `run_agent_loop` already resolved for that run, the same one face ① of
/// that run reads.
#[must_use]
pub(crate) fn owner_visible_via(
    ext: Option<&crate::extension::ExtensionManager>,
    owner: &str,
    ctx: &VisibilityCtx,
) -> bool {
    ext.is_some_and(|m| m.plugin_visible(owner, ctx))
}

/// Face ④ (dispatch): admit a resolved slash command unless its owner is a
/// plugin this session may not see. `mode` is the JSON
/// `serialize_parsed_command` produced; an absent `owning_plugin` key is
/// "no owner", while a present key that is not a string is a malformed
/// owner and is refused — "I cannot read the owner" must not be read as
/// "there is none". The refusal names the plugin so the operator knows
/// which project to enter — fail-closed, not fail-dead.
pub fn slash_owner_admits(
    mode: &serde_json::Value,
    ctx: &VisibilityCtx,
    visible: impl Fn(&str, &VisibilityCtx) -> bool,
) -> Result<(), String> {
    match mode.get("owning_plugin") {
        None => Ok(()),
        Some(serde_json::Value::String(owner)) if visible(owner, ctx) => Ok(()),
        Some(serde_json::Value::String(owner)) => Err(format!(
            "this command belongs to plugin `{owner}`, which is not available to this \
             session's project; enter the project that installed it to use it"
        )),
        Some(other) => Err(format!(
            "slash command metadata names an owner but `owning_plugin` is not a string \
             ({other}); refusing to dispatch"
        )),
    }
}

/// Parse a scope string from CLI --scope argument
pub fn parse_scope(s: &str) -> Result<PluginScope, String> {
    match s.to_lowercase().as_str() {
        "user" => Ok(PluginScope::User),
        "project" => Ok(PluginScope::Project),
        "local" => Ok(PluginScope::Local),
        _ => Err(format!(
            "Invalid scope '{s}'. Expected: user, project, local"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_scope_install_dir_user() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let root = crate::utils::paths::get_config_dir().unwrap();
        // ALEPH_HOME may be relocated to a path without a literal `.aleph` component.
        assert_eq!(
            scope_install_dir(PluginScope::User, None).unwrap(),
            root.join("plugins/installed")
        );
    }

    #[test]
    fn test_scope_install_dir_project() {
        let project = tempdir().unwrap();
        let result = scope_install_dir(PluginScope::Project, Some(project.path()));
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), project.path().join(".aleph/plugins"));
    }

    #[test]
    fn test_scope_install_dir_local() {
        let project = tempdir().unwrap();
        let result = scope_install_dir(PluginScope::Local, Some(project.path()));
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), project.path().join(".aleph/plugins.local"));
    }

    #[test]
    fn test_scope_install_dir_project_requires_dir() {
        let result = scope_install_dir(PluginScope::Project, None);
        assert!(result.is_err());
        let msg = result.unwrap_err();
        assert!(
            msg.contains("Project scope requires a project directory"),
            "got: {msg}"
        );
    }

    #[test]
    fn test_scope_install_dir_local_requires_dir() {
        let result = scope_install_dir(PluginScope::Local, None);
        assert!(result.is_err());
        let msg = result.unwrap_err();
        assert!(
            msg.contains("Local scope requires a project directory"),
            "got: {msg}"
        );
    }

    #[test]
    fn test_parse_scope() {
        assert_eq!(parse_scope("user").unwrap(), PluginScope::User);
        assert_eq!(parse_scope("project").unwrap(), PluginScope::Project);
        assert_eq!(parse_scope("local").unwrap(), PluginScope::Local);

        // Case insensitive
        assert_eq!(parse_scope("USER").unwrap(), PluginScope::User);
        assert_eq!(parse_scope("Project").unwrap(), PluginScope::Project);

        // Invalid
        let err = parse_scope("global").unwrap_err();
        assert!(err.contains("Invalid scope"), "got: {err}");
        let err2 = parse_scope("workspace").unwrap_err();
        assert!(
            err2.contains("Expected: user, project, local"),
            "got: {err2}"
        );
    }

    // ── visible_to truth table ────────────────────────────────────────────
    //
    // Global × {project, no project} and Project(p) × {same p, other p, none}.
    // "none" is the fail-closed row: a session bound to no project sees Global
    // only. Today every face shows everything; this is the behaviour change
    // the spec (§3.4) records.
    #[tokio::test]
    async fn directory_layers_plugin_lookup_and_calls_prefer_the_nearest_package() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let child = root.join("child");
        let sibling = root.join("sibling");
        std::fs::create_dir(&child).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        let run = crate::projects::RunDirectory {
            revision: 1,
            selection: crate::projects::SelectedDirectory {
                cwd: child.clone(),
                project_root: root.clone(),
            },
        };
        let package = |dir: &Path| PluginInstanceKey::new(ScopeKey::project(dir), "shared".into());
        let outer = package(&root);
        let inner = package(&child);
        let other = package(&sibling);
        crate::projects::with_run_directory(Some(child.clone()), Some(run), async {
            let ctx = VisibilityCtx::for_authorized_run();
            let mut packages = PluginPackageVisibility::default();
            packages.insert(&outer);
            packages.insert(&other);
            assert!(packages.allows(&outer.scope, &outer.runtime_key(), &ctx));
            assert!(PluginInstanceKey::runtime_key_allowed(
                &outer.runtime_key(),
                &ctx
            ));
            assert!(!packages.allows(&other.scope, &other.runtime_key(), &ctx));
            assert!(!PluginInstanceKey::runtime_key_allowed(
                &other.runtime_key(),
                &ctx
            ));
            assert!(!packages.allows(&ScopeKey::Global, "shared", &ctx));
            packages.insert(&inner);
            assert!(!packages.allows(&outer.scope, &outer.runtime_key(), &ctx));
            assert!(packages.allows(&inner.scope, &inner.runtime_key(), &ctx));
        })
        .await;
        assert!(!visible_to(
            &outer.scope,
            &VisibilityCtx::for_authorized_run()
        ));
        assert!(!visible_to(
            &outer.scope,
            &VisibilityCtx::from_project_root(Some(child))
        ));
    }

    #[test]
    fn visible_to_truth_table() {
        let p = tempdir().unwrap();
        let q = tempdir().unwrap();
        let in_p = VisibilityCtx {
            project_root: Some(canonical_root(p.path())),
        };
        let in_q = VisibilityCtx {
            project_root: Some(canonical_root(q.path())),
        };
        let nowhere = VisibilityCtx { project_root: None };

        assert!(visible_to(&ScopeKey::Global, &in_p), "Global × project");
        assert!(
            visible_to(&ScopeKey::Global, &nowhere),
            "Global × no project"
        );

        let key_p = ScopeKey::project(p.path());
        assert!(visible_to(&key_p, &in_p), "Project(p) × same p");
        assert!(!visible_to(&key_p, &in_q), "Project(p) × other project");
        assert!(
            !visible_to(&key_p, &nowhere),
            "Project(p) × no project (fail-closed)"
        );
    }

    /// `ScopeKey::project` canonicalises, so a key built from `/var/…` and a
    /// ctx built from `/private/var/…` (macOS) still compare equal. Without
    /// this every macOS tempdir-based project would be invisible to itself.
    #[test]
    fn project_key_survives_symlinked_spellings() {
        let p = tempdir().unwrap();
        let canonical = p.path().canonicalize().unwrap();
        let key_raw = ScopeKey::project(p.path());
        let key_canon = ScopeKey::project(&canonical);
        assert_eq!(key_raw, key_canon);
        let ctx = VisibilityCtx {
            project_root: Some(canonical),
        };
        assert!(visible_to(&key_raw, &ctx));
    }

    /// A root that does not exist keeps its literal spelling (no panic, no
    /// silent `Global`): the comparison degrades to string equality, the same
    /// rule the hook executor's gate applied before it moved here.
    #[test]
    fn project_key_of_a_missing_dir_is_still_a_project_key() {
        let ghost = std::path::Path::new("/definitely/not/here/aleph-p2");
        match ScopeKey::project(ghost) {
            ScopeKey::Project(root) => assert_eq!(root, ghost),
            ScopeKey::Global => panic!("a missing dir must not decay to Global"),
        }
    }

    /// The derivation hooks have always used: task-local first, daemon CWD
    /// second. Inside a `with_project_root(Some(p))` scope the ctx is `p`.
    #[tokio::test]
    async fn for_session_reads_the_run_task_local() {
        let p = tempdir().unwrap();
        let want = canonical_root(p.path());
        let got = crate::projects::with_project_root(Some(p.path().to_path_buf()), async {
            VisibilityCtx::for_session()
        })
        .await;
        assert_eq!(got.project_root, Some(want));
    }

    /// Outside any scope (or with an explicit `None` override) the daemon CWD
    /// stands in — plain-server mode, where "the project" is the directory the
    /// operator launched from. This is NOT a new rule: `project_scope_allows`
    /// applied it to project hooks before this round.
    ///
    /// The cwd is process-global and one sibling test (`teams::dispatcher::
    /// runner`) moves it briefly, so the equality is asserted only when the
    /// reads bracketing `for_session()` agree — otherwise the read raced.
    #[tokio::test]
    async fn for_session_falls_back_to_the_daemon_cwd() {
        let before = std::env::current_dir().ok().map(|c| canonical_root(&c));
        let got =
            crate::projects::with_project_root(None, async { VisibilityCtx::for_session() }).await;
        let after = std::env::current_dir().ok().map(|c| canonical_root(&c));
        if before == after {
            assert_eq!(got.project_root, before);
        }
        assert!(got.project_root.is_some(), "the test process has a cwd");
    }

    /// The request-side entry point is the same function fed from the field
    /// instead of the task-local: same canonicalisation, same fallback.
    #[test]
    fn from_project_root_canonicalises_and_matches_the_key() {
        let p = tempdir().unwrap();
        let ctx = VisibilityCtx::from_project_root(Some(p.path().to_path_buf()));
        assert!(visible_to(&ScopeKey::project(p.path()), &ctx));
    }

    #[test]
    fn from_discovery_yields_project_only_for_project_scopes() {
        use crate::discovery::{DiscoveredPath, DiscoveryScope, DiscoverySource, GlobalRoot};
        let root = tempdir().unwrap();
        let plugin_dir = root.path().join(".aleph/plugins/x");

        // `DiscoveredPath::in_project` was cut on 2026-11-21 (the discovery
        // audit): production never called it. The project scope is still
        // exercised here, assembled the way production assembles it.
        let in_project = DiscoveredPath {
            path: plugin_dir.clone(),
            priority: 20,
            scope: DiscoveryScope::Project {
                root: root.path().to_path_buf(),
            },
        };
        assert_eq!(in_project.source(), DiscoverySource::Project);
        assert_eq!(
            ScopeKey::from_discovery(&in_project),
            ScopeKey::project(root.path())
        );

        for global in [
            GlobalRoot::Aleph,
            GlobalRoot::Claude,
            GlobalRoot::Agents,
            GlobalRoot::ClaudeCache,
        ] {
            let d = DiscoveredPath::global(plugin_dir.clone(), global, 10);
            assert_ne!(d.source(), DiscoverySource::Project);
            assert_eq!(ScopeKey::from_discovery(&d), ScopeKey::Global, "{global:?}");
        }
    }

    #[test]
    fn retain_visible_plugin_skills_keeps_non_plugin_and_visible_plugin_skills_only() {
        use crate::domain::skill::{PluginId, SkillContent, SkillManifest, SkillSource};
        let p = tempdir().unwrap();
        let mk = |id: &str, src: SkillSource| {
            SkillManifest::new(id, id, format!("{id} desc"), SkillContent::new("body"), src)
        };
        let manifests = vec![
            mk("bundled-one", SkillSource::Bundled),
            mk(
                "proj-plugin-skill",
                SkillSource::Plugin(PluginId::new("proj-plugin")),
            ),
            mk(
                "global-plugin-skill",
                SkillSource::Plugin(PluginId::new("global-plugin")),
            ),
            mk(
                "orphan-plugin-skill",
                SkillSource::Plugin(PluginId::new("unknown-plugin")),
            ),
        ];
        let lookup = |id: &str| match id {
            "proj-plugin" => Some(ScopeKey::project(p.path())),
            "global-plugin" => Some(ScopeKey::Global),
            _ => None,
        };
        let names = |ctx: &VisibilityCtx| -> Vec<String> {
            retain_visible_plugin_skills(manifests.clone(), ctx, |owner, ctx| {
                lookup(owner).is_some_and(|scope| visible_to(&scope, ctx))
            })
            .iter()
            .map(|m| m.name().to_string())
            .collect()
        };
        let in_p = VisibilityCtx {
            project_root: Some(canonical_root(p.path())),
        };
        let nowhere = VisibilityCtx { project_root: None };
        assert_eq!(
            names(&in_p),
            vec!["bundled-one", "proj-plugin-skill", "global-plugin-skill"]
        );
        // No project: the project plugin's skill is gone; the orphan (a plugin
        // id the registry cannot name) is gone in BOTH contexts — fail-closed.
        assert_eq!(names(&nowhere), vec!["bundled-one", "global-plugin-skill"]);
    }

    fn owned_tool(
        id: &str,
        source: crate::tool_metadata::ToolSource,
    ) -> crate::tool_metadata::UnifiedTool {
        crate::tool_metadata::UnifiedTool::new(id, id, "d", source)
    }

    #[test]
    fn retain_visible_owned_commands_drops_only_invisible_owners() {
        use crate::tool_metadata::ToolSource;
        let p = tempdir().unwrap();
        let tools = vec![
            owned_tool("builtin:help", ToolSource::Builtin),
            owned_tool(
                "skill:user-skill",
                ToolSource::Skill {
                    id: "user-skill".into(),
                    plugin_id: None,
                },
            ),
            owned_tool(
                "skill:proj:cmd",
                ToolSource::Skill {
                    id: "proj:cmd".into(),
                    plugin_id: Some("proj".into()),
                },
            ),
            owned_tool(
                "plugin:proj:tool",
                ToolSource::Plugin {
                    plugin_id: "proj".into(),
                },
            ),
            owned_tool(
                "plugin:glob:tool",
                ToolSource::Plugin {
                    plugin_id: "glob".into(),
                },
            ),
            // Face ⑤ reaching face ④: a plugin-declared MCP server's tool is
            // owned by that plugin; a user `mcp.json` server's is not.
            owned_tool(
                "mcp:plugin:proj/srv:srv__t",
                ToolSource::Mcp {
                    server: "plugin:proj/srv".into(),
                },
            ),
            owned_tool(
                "mcp:github:gh__t",
                ToolSource::Mcp {
                    server: "github".into(),
                },
            ),
        ];
        let visible = |id: &str, ctx: &VisibilityCtx| match id {
            "proj" => visible_to(&ScopeKey::project(p.path()), ctx),
            "glob" => true,
            _ => false,
        };
        let ids = |ctx: &VisibilityCtx| -> Vec<String> {
            retain_visible_owned_commands(tools.clone(), ctx, visible)
                .into_iter()
                .map(|t| t.id)
                .collect()
        };
        let in_p = VisibilityCtx {
            project_root: Some(canonical_root(p.path())),
        };
        let nowhere = VisibilityCtx { project_root: None };
        assert_eq!(
            ids(&in_p),
            vec![
                "builtin:help",
                "skill:user-skill",
                "skill:proj:cmd",
                "plugin:proj:tool",
                "plugin:glob:tool",
                "mcp:plugin:proj/srv:srv__t",
                "mcp:github:gh__t"
            ]
        );
        assert_eq!(
            ids(&nowhere),
            vec![
                "builtin:help",
                "skill:user-skill",
                "plugin:glob:tool",
                "mcp:github:gh__t"
            ]
        );
    }

    /// The one derivation of a catalog row's owner names the plugin behind
    /// a plugin-declared MCP server through the same codec the run loop's
    /// MCP join uses, and nobody behind a user server.
    #[test]
    fn catalog_owner_decodes_plugin_mcp_servers_with_the_join_codec() {
        use crate::tool_metadata::ToolSource;
        let owned = owned_tool(
            "mcp:plugin:proj/srv:t",
            ToolSource::Mcp {
                server: crate::extension::mcp_config::plugin_server_id("proj", "srv"),
            },
        );
        assert_eq!(catalog_owner(&owned), Some("proj"));
        let user = owned_tool(
            "mcp:github:t",
            ToolSource::Mcp {
                server: "github".into(),
            },
        );
        assert_eq!(catalog_owner(&user), None);
    }

    #[test]
    fn slash_owner_admits_is_a_no_op_without_an_owner_and_refuses_an_invisible_one() {
        let p = tempdir().unwrap();
        let visible = |id: &str, ctx: &VisibilityCtx| {
            id == "proj" && visible_to(&ScopeKey::project(p.path()), ctx)
        };
        let in_p = VisibilityCtx {
            project_root: Some(canonical_root(p.path())),
        };
        let nowhere = VisibilityCtx { project_root: None };

        let unowned = serde_json::json!({"type": "direct_tool", "tool_id": "help", "args": ""});
        assert!(slash_owner_admits(&unowned, &nowhere, visible).is_ok());

        let owned = serde_json::json!({
            "type": "skill", "skill_id": "proj:cmd", "owning_plugin": "proj", "args": ""
        });
        assert!(slash_owner_admits(&owned, &in_p, visible).is_ok());
        let refusal = slash_owner_admits(&owned, &nowhere, visible).unwrap_err();
        assert!(
            refusal.contains("proj"),
            "the refusal names the plugin: {refusal}"
        );

        // A present-but-malformed owner is not "no owner": fail-closed, even
        // in the project the plugin would be visible from.
        let malformed = serde_json::json!({"type": "direct_tool", "owning_plugin": 7});
        let refusal = slash_owner_admits(&malformed, &in_p, visible)
            .expect_err("a non-string owner must be refused");
        assert!(refusal.contains("owning_plugin"), "{refusal}");
    }
}
