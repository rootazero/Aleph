//! Agent registry for managing agent definitions.

use crate::extension::visibility::{canonical_root, VisibilityCtx};
use crate::sync_primitives::{Arc, Mutex, RwLock};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use tracing::warn;

use crate::agents::types::{AgentDef, AgentMode, AgentSource, ContextMode};

/// One plugin-shipped sub-agent with the visibility key of the plugin that
/// shipped it. `AgentDef` carries no plugin id (its `id` is the agent name),
/// so the key rides beside it rather than being re-derived from a name.
#[derive(Debug, Clone)]
pub struct PluginSubagent {
    pub scope_key: crate::extension::visibility::ScopeKey,
    pub(crate) owner: Option<String>,
    pub def: AgentDef,
}

/// Plugin-shipped sub-agent definitions, published by
/// `ExtensionManager::load_all` after every (re)load and consumed lazily by
/// [`AgentRegistry::resolve`] (delegation) and the harness prompt builder
/// (`<available_agents>` catalog). Mirrors `utils::paths::PLUGIN_SKILL_DIRS`:
/// the extension manager owns the authoritative plugin definitions but runs
/// long after the registry's callers are constructed, so a process-global
/// publish is used instead of threading the list through every boot seam. Empty
/// until the first `load_all` — plugins aren't loaded before then and resolve /
/// catalog only run per-request afterwards. Lowest precedence: read only on a
/// registry miss (resolve) or insert-if-absent (catalog), so a builtin / user /
/// project agent of the same id always wins. Each entry carries the
/// `ScopeKey` of the plugin that shipped it — [`visible_plugin_subagents`]
/// filters by it, and is the only path every reader below should use.
static PLUGIN_SUBAGENTS: OnceLock<RwLock<Arc<[PluginSubagent]>>> = OnceLock::new();

fn plugin_subagents_lock() -> &'static RwLock<Arc<[PluginSubagent]>> {
    PLUGIN_SUBAGENTS.get_or_init(|| RwLock::new(Arc::new([])))
}

/// Publish the installed plugins' sub-agent definitions for delegation +
/// catalog surfacing. Replaces the previous set wholesale (called after every
/// extension (re)load so the set stays in sync with what is installed).
pub fn publish_plugin_subagents(agents: Vec<PluginSubagent>) {
    let mut guard = plugin_subagents_lock()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = Arc::from(agents.into_boxed_slice());
}

/// Snapshot the currently-published plugin sub-agent definitions.
#[must_use]
pub fn plugin_subagents() -> Arc<[PluginSubagent]> {
    Arc::clone(
        &plugin_subagents_lock()
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

/// The plugin sub-agents a session in `ctx` may delegate to. Every reader of
/// [`plugin_subagents`] that reaches the model goes through this — the
/// prompt catalog, `resolve`, and the two id listings — so they cannot
/// disagree about which plugin agents exist for a given project.
#[must_use]
pub fn visible_plugin_subagents(
    ctx: &crate::extension::visibility::VisibilityCtx,
) -> Vec<AgentDef> {
    plugin_subagents()
        .iter()
        .filter(|agent| match &agent.owner {
            Some(owner) => crate::extension::try_extension_manager()
                .is_some_and(|manager| manager.plugin_visible(owner, ctx)),
            None => crate::extension::visibility::visible_to(&agent.scope_key, ctx),
        })
        .map(|p| p.def.clone())
        .collect()
}

/// Identity of the effective definition, independent of the selector alias.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RolePin {
    pub id: String,
    pub source: String,
    pub digest: [u8; 32],
}

impl RolePin {
    pub fn new(role: &AgentDef) -> Self {
        use sha2::{Digest, Sha256};
        // AgentDef skips these two fields on the wire. Both change execution.
        let mut definition =
            serde_json::json!([role, role.system_prompt, role.allowed_tools_explicit]);
        // Inline MCP environments are hash maps.
        definition.sort_all_objects();
        Self {
            id: role.id.clone(),
            source: match role.source {
                AgentSource::Builtin => "builtin",
                AgentSource::User => "user",
                AgentSource::Project => "project",
                AgentSource::Plugin => "plugin",
            }
            .into(),
            digest: Sha256::digest(definition.to_string().as_bytes()).into(),
        }
    }
}

/// Read each tier once so one catalog cannot mix different file revisions.
struct RoleDefinitions {
    local: HashMap<String, AgentDef>,
    plugins: Vec<AgentDef>,
}

impl RoleDefinitions {
    fn resolve(&self, id: &str) -> Option<&AgentDef> {
        self.local
            .get(id)
            .or_else(|| normalize_agent_alias(id).and_then(|alias| self.local.get(alias)))
            .or_else(|| self.plugins.iter().find(|def| def.id == id))
    }

    fn resolve_spawnable(&self, id: &str) -> Option<AgentDef> {
        let mut role = self
            .resolve(id)
            .filter(|def| def.mode == AgentMode::SubAgent && def.id != "main")?
            .clone();
        if matches!(role.id.as_str(), "verify" | "loop-auditor") {
            role.context_mode = ContextMode::Fresh;
        }
        Some(role)
    }

    fn ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = self
            .local
            .keys()
            .cloned()
            .chain(self.plugins.iter().map(|a| a.id.clone()))
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }
}

/// Registry for managing agent definitions
pub struct AgentRegistry {
    agents: RwLock<HashMap<String, AgentDef>>,
    user_overlay: Mutex<Option<UserOverlay>>,
}

struct UserOverlay {
    home: PathBuf,
    last_good: Vec<AgentDef>,
}

/// Precedence of one agent source when two definitions claim the same id.
///
/// Mirrors the loader's tier order (project > user > builtin — see
/// `crate::agents::loader`) and the resolution order of
/// [`AgentRegistry::resolve`] (a plugin definition is consulted last and
/// never enters this registry at all, so it ranks with the lowest tier).
/// The registry decides a duplicate id by this order rather than by whoever
/// called `register` last, so the outcome does not depend on registration
/// timing.
fn source_rank(source: AgentSource) -> u8 {
    match source {
        AgentSource::Project => 2,
        AgentSource::User => 1,
        AgentSource::Builtin | AgentSource::Plugin => 0,
    }
}

impl Default for AgentRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentRegistry {
    /// Create a new empty registry
    #[must_use]
    pub fn new() -> Self {
        Self {
            agents: RwLock::new(HashMap::new()),
            user_overlay: Mutex::new(None),
        }
    }

    /// Create a registry with built-in agents
    #[must_use]
    pub fn with_builtins() -> Self {
        let registry = Self::new();
        for agent in builtin_agents() {
            registry.register(agent);
        }
        registry
    }

    /// Register an agent definition.
    ///
    /// A duplicate id is NOT silently swallowed: the tier that wins (see
    /// [`source_rank`]) decides which definition is in force, and the
    /// collision is reported through `tracing::warn!`. An unconditional
    /// insert made the outcome depend on registration order — a user-tier
    /// definition could take over a builtin id (or the reverse) with nothing
    /// in the log to say which definition is now in force.
    pub fn register(&self, agent: AgentDef) {
        // Recover from poisoned lock — the data is still valid after a panic
        let mut agents = self.agents.write().unwrap_or_else(|e| {
            warn!("AgentRegistry lock poisoned during register, recovering");
            e.into_inner()
        });
        let incoming_rank = source_rank(agent.source);
        if let Some(existing) = agents.get(&agent.id) {
            if incoming_rank < source_rank(existing.source) {
                warn!(
                    id = %agent.id,
                    incoming_source = ?agent.source,
                    kept_source = ?existing.source,
                    "AgentRegistry::register: duplicate agent id — the registered definition has \
                     higher precedence and is kept; the incoming definition is ignored"
                );
                return;
            }
            warn!(
                id = %agent.id,
                incoming_source = ?agent.source,
                shadowed_source = ?existing.source,
                "AgentRegistry::register: duplicate agent id — the incoming definition replaces \
                 the registered one"
            );
        }
        agents.insert(agent.id.clone(), agent);
    }

    /// Get an agent by ID
    pub fn get(&self, id: &str) -> Option<AgentDef> {
        self.local_definitions(None).remove(id)
    }

    fn local_definitions(&self, root: Option<&Path>) -> HashMap<String, AgentDef> {
        let mut agents = self
            .agents
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        // Serialize refresh and publication so a late read cannot undo a newer restriction.
        if let Some(overlay) = self
            .user_overlay
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            match crate::agents::loader::load_user_overlay(&overlay.home, &overlay.last_good) {
                Ok(roles) => overlay.last_good = roles,
                Err(error) => warn!(%error, "retaining the last readable user roles"),
            }
            for agent in &overlay.last_good {
                agents.insert(agent.id.clone(), agent.clone());
            }
        }
        if let Some(root) = root {
            for agent in crate::agents::loader::load_project_overlay(root).unwrap_or_default() {
                agents.insert(agent.id.clone(), agent);
            }
        }
        agents
    }

    fn definitions(&self, root: Option<&Path>, visibility: VisibilityCtx) -> RoleDefinitions {
        RoleDefinitions {
            local: self.local_definitions(root),
            plugins: visible_plugin_subagents(&visibility),
        }
    }

    fn authorized_definitions(&self, root: Option<&Path>) -> RoleDefinitions {
        // A run without a project is global-only, even in a project-local daemon.
        self.definitions(
            root,
            VisibilityCtx {
                project_root: root.map(canonical_root),
            },
        )
    }

    fn lookup_definitions(&self, root: Option<&Path>) -> RoleDefinitions {
        // Non-run lookups retain the plain server's working-directory fallback.
        self.definitions(
            root,
            VisibilityCtx::from_project_root(root.map(Path::to_owned)),
        )
    }

    /// List the globally registered IDs in lexical order.
    pub fn list_ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = self.local_definitions(None).into_keys().collect();
        ids.sort();
        ids
    }

    /// Selectors accepted by non-run lookup, including primary agents and the
    /// plain server's working-directory plugins. Delegation uses spawnable_agent_ids.
    pub fn available_agent_ids(&self, project_root: Option<&std::path::Path>) -> Vec<String> {
        self.lookup_definitions(project_root).ids()
    }

    /// Inspect primary and child roles from one authorized snapshot. On a miss,
    /// return only names visible to that same request.
    pub(crate) fn inspect_for_run(
        &self,
        id: &str,
        project_root: Option<&Path>,
    ) -> Result<AgentDef, Vec<String>> {
        let definitions = self.authorized_definitions(project_root);
        definitions
            .resolve(id)
            .cloned()
            .ok_or_else(|| definitions.ids())
    }

    /// The authorized project is explicit. None never inherits the daemon's directory.
    pub fn spawnable_roles(&self, project_root: Option<&Path>) -> Vec<AgentDef> {
        let definitions = self.authorized_definitions(project_root);
        definitions
            .ids()
            .into_iter()
            .filter_map(|id| {
                // An alias can shadow a plugin. Advertise the canonical role once.
                definitions
                    .resolve_spawnable(&id)
                    .filter(|role| role.id == id)
            })
            .collect()
    }

    /// The subset of [`Self::available_agent_ids`] that is legal to *spawn*.
    ///
    /// Primary-mode definitions are excluded for the same reason
    /// [`Self::resolve_spawnable`] rejects them: `main` carries
    /// `allowed_tools = ["*"]`. Printing them in the "Unknown agent_type"
    /// error is how a model discovers the string `main` in the first place,
    /// so the disclosure surface has to agree with the gate.
    pub fn spawnable_agent_ids(&self, project_root: Option<&std::path::Path>) -> Vec<String> {
        self.spawnable_roles(project_root)
            .into_iter()
            .map(|role| role.id)
            .collect()
    }

    /// Apply the same selector and mode checks as the model's catalog.
    pub fn resolve_spawnable(
        &self,
        id: &str,
        project_root: Option<&std::path::Path>,
    ) -> Option<AgentDef> {
        self.authorized_definitions(project_root)
            .resolve_spawnable(id)
    }

    /// List all sub-agents (excluding primary, sorted by id)
    pub fn list_subagents(&self) -> Vec<AgentDef> {
        let agents = self.local_definitions(None);
        let mut result: Vec<AgentDef> = agents
            .values()
            .filter(|a| a.mode == AgentMode::SubAgent)
            .cloned()
            .collect();
        result.sort_by(|a, b| a.id.cmp(&b.id));
        result
    }

    /// Keep the user directory live so edits and removals take effect on the next lookup.
    /// Project definitions participate in collision reporting but stay scoped to their run.
    pub fn register_from_dirs(
        &self,
        home_dir: &std::path::Path,
        project_dir: Option<&std::path::Path>,
    ) -> Result<Vec<crate::agents::loader::ShadowEvent>, crate::agents::loader::LoaderError> {
        let last_good = crate::agents::loader::load_user_overlay(home_dir, &[])?;
        let (_, shadows) = crate::agents::loader::merge_agents(&last_good, project_dir)?;
        *self.user_overlay.lock().unwrap_or_else(|e| e.into_inner()) = Some(UserOverlay {
            home: home_dir.to_owned(),
            last_good,
        });
        Ok(shadows)
    }

    /// Look up an agent by ID, consulting a per-project overlay first.
    ///
    /// When `project_root` is `Some`, the corresponding
    /// `<project_root>/.aleph/agents/{id}.md` shadows the globally
    /// registered agent for `id`. When `None`, when the project file
    /// does not exist, or when reading the overlay errors, falls
    /// through to [`Self::get`].
    ///
    /// The overlay is read lazily on each call — no caching. Project
    /// overlays are small (typically <10 agent files) and `scan_dir`
    /// only enumerates `.md` files, so the per-call IO cost stays well
    /// below a single LLM round-trip. If profiling later flags this
    /// path, the right answer is a small `Mutex<HashMap<PathBuf, …>>`
    /// keyed on the project root.
    pub fn lookup_with_overlay(
        &self,
        id: &str,
        project_root: Option<&std::path::Path>,
    ) -> Option<AgentDef> {
        self.local_definitions(project_root).remove(id)
    }

    /// Resolve an `agent_type` selector to a definition, tolerating the
    /// vocabulary variations a model naturally emits.
    ///
    /// Resolution is two-pass and strictly non-destructive:
    ///   1. Exact match via [`Self::lookup_with_overlay`] — project overlays
    ///      and custom file-defined ids always win and behave identically to
    ///      before; case-sensitive, no aliasing.
    ///   2. On miss, canonicalize the selector (`normalize_agent_alias`:
    ///      trim + lowercase + alias table) and retry the lookup once.
    ///
    /// On a full registry + alias miss, a third pass consults the
    /// process-global plugin sub-agents ([`plugin_subagents`], published by
    /// `ExtensionManager::load_all`) by exact id, filtered through
    /// [`visible_plugin_subagents`] against `project_root` — so a
    /// plugin-shipped agent is delegatable only when its owning plugin is
    /// visible to this call's project AND no builtin / user / project agent
    /// claims the id (plugin is lowest precedence).
    ///
    /// A genuinely unknown selector still returns `None`, so callers keep
    /// surfacing their "Unknown `agent_type`. Available: …" error. This closes
    /// the brittleness where a model picking `general-purpose`, `Explore`, or
    /// `planner` (Claude Code conventions) hard-errored instead of resolving
    /// to `default` / `explore` / `plan`. Mirrors the canonicalization the
    /// project already applies in [`crate::agents::thinking::normalize_think_level`]
    /// and `ProtocolAdapter::normalize_model_id` — boundary input normalization,
    /// not LLM reasoning (R7-safe).
    pub fn resolve(&self, id: &str, project_root: Option<&std::path::Path>) -> Option<AgentDef> {
        self.lookup_definitions(project_root).resolve(id).cloned()
    }
}

/// Canonicalize a built-in `agent_type` selector, tolerating casing and the
/// common synonyms a model trained on Claude Code conventions emits
/// (`general-purpose`, `Explore`, `planner`, …). Returns the canonical
/// built-in id, or `None` when the selector matches no known alias — in which
/// case [`AgentRegistry::resolve`] reports it as genuinely unknown rather than
/// masking a typo.
///
/// Only built-in ids are aliased; project/user-defined agents are matched
/// exactly in the first resolution pass and never routed through this table.
fn normalize_agent_alias(raw: &str) -> Option<&'static str> {
    // Lowercase once so resolution is case-insensitive — a model emitting the
    // Claude Code convention (`Explore`, `PLAN`, `Verify`) must still resolve to
    // the canonical built-in id. Arms return the `'static` spelling, never the
    // borrowed input (which is tied to the caller's `raw`).
    let lowered = raw.trim().to_ascii_lowercase();
    match lowered.as_str() {
        "default" | "general" | "general-purpose" | "general_purpose" | "gp" => Some("default"),
        "explore" | "explorer" | "exploration" => Some("explore"),
        "plan" | "planner" | "planning" => Some("plan"),
        "verify" | "verifier" | "verification" => Some("verify"),
        "researcher" | "research" => Some("researcher"),
        "coder" | "code" | "coding" => Some("coder"),
        "main" => Some("main"),
        _ => None,
    }
}

/// Ids of builtin agents whose `AgentMode::Primary` (or, by future policy,
/// any other elevated-mode role) is reserved against disk overrides. The
/// loader consults this list at parse time so a user/project `<id>.md`
/// cannot shadow a builtin Primary agent — flipping it to SubAgent via the
/// loader's mode coercion and surviving `resolve_spawnable`'s mode filter
/// (see `agents::loader` reserved-id check).
///
/// The list is a **literal mirror** of the `AgentMode::Primary` entries in
/// [`builtin_agents`]: a runtime derivation would need `static` storage of
/// owned strings (the `AgentDef.id` values come back as `String`), which
/// the `&'static str` return type rules out. The drift guard lives at
/// [`builtin_primary_ids_mirror_builtin_agents`]: adding a new Primary
/// builtin without joining this list fails the build rather than silently
/// letting a disk overlay hijack the new id.
#[must_use]
pub fn builtin_primary_ids() -> Vec<&'static str> {
    // The list is a literal because the underlying `AgentDef.id` strings are
    // also literals (and the set is small + stable); a runtime derivation
    // would require `static` storage of owned strings.
    vec!["main"]
}

#[must_use]
pub fn builtin_agents() -> Vec<AgentDef> {
    vec![
        // Main agent - full access. Hub tools (hub_*) are reachable via the
        // wildcard; install safety is enforced by the operator-tier gate
        // (method_authz), not agent scoping.
        AgentDef::new("main", AgentMode::Primary)
            .with_description("Primary agent that responds directly to user")
            .with_allowed_tools(vec!["*".into()]),
        // Explore agent — INVESTIGATION named set (P2 Stage G demo migration).
        // Effective behavior unchanged: Stage B recursion guard blocks subagent
        // for SubAgent mode; denied_tools preserved. Default wildcard cleared so
        // only INVESTIGATION tools are allowed.
        AgentDef::new("explore", AgentMode::SubAgent)
            .with_description("Read-only codebase exploration specialist")
            .with_when_to_use(
                "When you need to search, read, or understand code without modifying anything",
            )
            .with_prompt_sections(vec!["explore_constraints".into()])
            .with_allowed_tool_sets(vec!["INVESTIGATION".into()])
            .with_denied_tools(vec!["file_write".into(), "file_edit".into(), "bash".into()])
            .with_max_iterations(20),
        // Loop-auditor — the governance layer's independent evidence collector
        // (spec 2026-07-19-graph-multiagent-fusion). Fresh context by design:
        // an auditor that shares the auditee's memory/context can only confirm
        // the auditee's own story ("agents reading the same data prove each
        // other right"). Can measure (bash → real exit codes / counts,
        // governance_metrics → the standing corrections/dreaming probes the
        // audit template orders — bash cannot reach the sandbox-walled
        // ~/.aleph/data, which is why the tool exists) and read; cannot
        // rewrite; network search denied per audit doctrine.
        AgentDef::new("loop-auditor", AgentMode::SubAgent)
            .with_description("Independent-context evidence collector for governance loops")
            .with_when_to_use(
                "When an audit/watcher governance turn needs independently gathered \
                 evidence: run anchor probes, re-measure claimed numbers, verify a \
                 reviewed deliverable against reality. Read-and-measure only.",
            )
            .with_context_mode(ContextMode::Fresh)
            .with_allowed_tool_sets(vec!["READ_ONLY".into()])
            .with_allowed_tools(vec!["bash".into(), "governance_metrics".into()])
            .with_denied_tools(vec![
                "file_write".into(),
                "file_edit".into(),
                "search".into(),
                "web_fetch".into(),
            ])
            .with_max_iterations(15),
        // Coder agent - file operations
        AgentDef::new("coder", AgentMode::SubAgent)
            .with_description("Code writing specialist with file operations")
            .with_when_to_use("When you need to write, edit, or create code files")
            .with_prompt_sections(vec!["coder_guidelines".into()])
            .with_allowed_tools(vec![
                "file_read".into(),
                "file_write".into(),
                "file_edit".into(),
                "file_ops".into(),
                "bash".into(),
            ])
            .with_max_iterations(30),
        // Researcher agent - search and web
        AgentDef::new("researcher", AgentMode::SubAgent)
            .with_description("Web and document research specialist")
            .with_when_to_use(
                "When you need to search the web, fetch URLs, or gather external information",
            )
            .with_prompt_sections(vec!["researcher_protocol".into()])
            .with_allowed_tools(vec![
                "search".into(),
                "web_fetch".into(),
                "file_read".into(),
            ])
            .with_denied_tools(vec!["file_write".into(), "file_edit".into(), "bash".into()])
            .with_max_iterations(15),
        // Default agent - general-purpose sub-agent
        AgentDef::new("default", AgentMode::SubAgent)
            .with_description("General-purpose sub-agent")
            .with_when_to_use("When no specialized agent fits the task")
            .with_context_mode(ContextMode::Summary),
        // Plan agent - read-only planner
        AgentDef::new("plan", AgentMode::SubAgent)
            .with_description("Read-only planning and analysis specialist")
            .with_when_to_use(
                "When you need to analyze requirements, design architecture, or create plans",
            )
            .with_prompt_sections(vec!["plan_protocol".into()])
            .with_allowed_tools(vec!["file_ops".into(), "file_read".into()])
            .with_denied_tools(vec!["file_write".into(), "file_edit".into()])
            .with_max_iterations(20)
            .with_context_mode(ContextMode::Summary),
        // Verify agent - adversarial verifier (read-only).
        // Hub tools are denied explicitly so the wildcard cannot reach them —
        // verify must not install/mutate; denied_tools short-circuits the "*" wildcard.
        AgentDef::new("verify", AgentMode::SubAgent)
            .with_description("Adversarial verification specialist")
            .with_when_to_use("When you need to independently verify that work was done correctly")
            .with_prompt_sections(vec!["verify_protocol".into()])
            .with_allowed_tools(vec!["*".into()])
            .with_denied_tools(vec![
                "file_write".into(),
                "file_edit".into(),
                // Whole Hub family, read-only members included — the verifier
                // stays on the work it was asked to check. `denied_tools` is an
                // exact-match list, so a new hub tool must be added here or it
                // silently becomes reachable through the `*` allow; the
                // `verify_denies_every_hub_tool` test enforces that.
                "hub_catalog_search".into(),
                "hub_catalog_sync".into(),
                "hub_fetch_docs".into(),
                "hub_resolve_spec".into(),
                "hub_install_run".into(),
                "hub_install_verify".into(),
            ])
            .with_max_iterations(25)
            // Fresh, not Summary — the one default on this list that is a
            // correctness property rather than a convenience.
            //
            // `verify_protocol` tells this agent, in as many words, to "try to
            // break the implementation, don't confirm it" and to "report what
            // you actually observed (not what you expected)". A
            // `context_summary` is the *parent's own account of the work it
            // just did*: what it set out to do, what it believes it achieved,
            // why the tricky part is fine. Handing that to the verifier before
            // it looks at reality installs the expectation the role exists to
            // defeat — the agent was declared adversarial and then seeded with
            // the case for the defence.
            //
            // Pass acceptance criteria and evidence references in the task itself.
            .with_context_mode(ContextMode::Fresh),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_registry_new() {
        let registry = AgentRegistry::new();
        assert!(registry.list_ids().is_empty());
    }

    #[test]
    fn test_registry_register_and_get() {
        let registry = AgentRegistry::new();
        let agent = AgentDef::new("test", AgentMode::SubAgent);

        registry.register(agent);

        let retrieved = registry.get("test").unwrap();
        assert_eq!(retrieved.id, "test");
    }

    #[test]
    fn test_registry_get_nonexistent() {
        let registry = AgentRegistry::new();
        assert!(registry.get("nonexistent").is_none());
    }

    #[test]
    fn test_registry_list_ids() {
        let registry = AgentRegistry::new();
        registry.register(AgentDef::new("a", AgentMode::SubAgent));
        registry.register(AgentDef::new("b", AgentMode::SubAgent));

        let ids = registry.list_ids();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&"a".to_string()));
        assert!(ids.contains(&"b".to_string()));
    }

    #[test]
    fn test_registry_list_subagents() {
        let registry = AgentRegistry::new();
        registry.register(AgentDef::new("main", AgentMode::Primary));
        registry.register(AgentDef::new("explore", AgentMode::SubAgent));
        registry.register(AgentDef::new("coder", AgentMode::SubAgent));

        let subagents = registry.list_subagents();
        assert_eq!(subagents.len(), 2);
        assert!(subagents.iter().all(|a| a.mode == AgentMode::SubAgent));
    }

    #[test]
    fn test_with_builtins() {
        let registry = AgentRegistry::with_builtins();

        assert!(registry.get("main").is_some());
        assert!(registry.get("explore").is_some());
        assert!(registry.get("coder").is_some());
        assert!(registry.get("researcher").is_some());
    }

    #[test]
    fn test_builtin_agents_count() {
        let agents = builtin_agents();
        assert_eq!(agents.len(), 8);
        assert!(
            agents.iter().all(|a| a.id != "store"),
            "store agent must be retired"
        );
    }

    /// Drift guard for [`builtin_primary_ids`] — the list is a literal mirror
    /// of the `AgentMode::Primary` entries in [`builtin_agents`], not derived.
    /// Adding a new Primary builtin without joining this list would silently
    /// let a user/project `<id>.md` shadow the new id (the loader only
    /// refuses ids in `builtin_primary_ids`). The two lists must agree on
    /// every Primary id, in both directions:
    ///
    ///   * every Primary builtin id MUST appear in `builtin_primary_ids`
    ///     (otherwise the loader's mode coercion flips it to SubAgent and
    ///     `resolve_spawnable`'s gate never sees the shadowing attempt);
    ///   * every entry in `builtin_primary_ids` MUST be a Primary builtin
    ///     (otherwise a stale id is reserved against an agent that no longer
    ///     exists — the loader rejects a legitimate `<id>.md` for nothing).
    #[test]
    fn builtin_primary_ids_mirror_builtin_agents() {
        let reserved: std::collections::BTreeSet<&str> =
            builtin_primary_ids().into_iter().collect();
        // Bind the vec so the `&str` references outlive the iterator chain.
        // An inline `builtin_agents().iter()` would have the temporary Vec
        // dropped at the end of the expression, leaving the BTreeSet holding
        // dangling references.
        let builtins = builtin_agents();
        let primary_builtins: std::collections::BTreeSet<&str> = builtins
            .iter()
            .filter(|a| a.mode == AgentMode::Primary)
            .map(|a| a.id.as_str())
            .collect();
        assert_eq!(
            reserved, primary_builtins,
            "every Primary builtin id must be in `builtin_primary_ids` and vice versa — \
             a new Primary builtin needs both list updates, and a retired Primary \
             builtin needs both list removals"
        );
    }

    #[test]
    fn test_explore_agent_config() {
        let registry = AgentRegistry::with_builtins();
        let explore = registry.get("explore").unwrap();

        assert_eq!(explore.mode, AgentMode::SubAgent);
        // INVESTIGATION set members (canonical builtin names):
        assert!(explore.is_tool_allowed("file_read"));
        assert!(explore.is_tool_allowed("file_ops"));
        assert!(explore.is_tool_allowed("search"));
        // denied_tools entries — write-side builtins must be blocked:
        assert!(!explore.is_tool_allowed("file_write"));
        assert!(!explore.is_tool_allowed("file_edit"));
        assert!(!explore.is_tool_allowed("bash"));
        assert_eq!(explore.max_iterations, Some(20));
    }

    #[test]
    fn test_coder_agent_config() {
        let registry = AgentRegistry::with_builtins();
        let coder = registry.get("coder").unwrap();

        assert!(coder.is_tool_allowed("file_write"));
        assert!(coder.is_tool_allowed("file_edit"));
        assert!(coder.is_tool_allowed("bash"));
        assert_eq!(coder.max_iterations, Some(30));
    }

    #[test]
    fn test_researcher_agent_config() {
        let registry = AgentRegistry::with_builtins();
        let researcher = registry.get("researcher").unwrap();

        assert!(researcher.is_tool_allowed("search"));
        assert!(researcher.is_tool_allowed("web_fetch"));
        assert!(!researcher.is_tool_allowed("file_write"));
        assert_eq!(researcher.max_iterations, Some(15));
    }

    #[test]
    fn test_verify_agent_config() {
        let registry = AgentRegistry::with_builtins();
        let verify = registry.get("verify").unwrap();
        assert_eq!(verify.mode, AgentMode::SubAgent);
        assert!(verify.is_tool_allowed("file_ops"));
        assert!(verify.is_tool_allowed("bash"));
        assert!(!verify.is_tool_allowed("file_write")); // read-only: write denied
        assert!(!verify.is_tool_allowed("file_edit")); // read-only: edit denied
        assert_eq!(verify.max_iterations, Some(25));
        assert_eq!(verify.prompt_sections, vec!["verify_protocol"]);
    }

    #[test]
    fn test_builtin_subagents_have_descriptions() {
        let registry = AgentRegistry::with_builtins();
        let subagents = registry.list_subagents();
        for agent in &subagents {
            assert!(
                !agent.description.is_empty(),
                "Agent '{}' should have a description",
                agent.id
            );
        }
    }

    #[test]
    fn test_builtin_subagents_have_when_to_use() {
        let registry = AgentRegistry::with_builtins();
        let subagents = registry.list_subagents();
        for agent in &subagents {
            assert!(
                agent.when_to_use.is_some(),
                "Agent '{}' should have when_to_use",
                agent.id
            );
        }
    }

    #[test]
    fn test_builtin_agents_have_prompt_sections() {
        let agents = builtin_agents();
        let by_id: std::collections::HashMap<&str, &AgentDef> =
            agents.iter().map(|a| (a.id.as_str(), a)).collect();

        // Main has no sections (uses default prompt builder flow)
        assert!(by_id["main"].prompt_sections.is_empty());

        // Sub-agents each have their specific section
        assert_eq!(
            by_id["explore"].prompt_sections,
            vec!["explore_constraints"]
        );
        assert_eq!(by_id["coder"].prompt_sections, vec!["coder_guidelines"]);
        assert_eq!(
            by_id["researcher"].prompt_sections,
            vec!["researcher_protocol"]
        );
        assert_eq!(by_id["verify"].prompt_sections, vec!["verify_protocol"]);
    }

    // --- lookup_with_overlay (R3 per-project overlay) ----------------------

    /// Helper: write `<dir>/.aleph/agents/<id>.md` with frontmatter matching
    /// `loader::UserFrontmatter` so `load_project_overlay` can parse it.
    fn write_project_agent(dir: &std::path::Path, id: &str, description: &str) {
        let agents_dir = dir.join(".aleph/agents");
        std::fs::create_dir_all(&agents_dir).expect("create .aleph/agents");
        let path = agents_dir.join(format!("{id}.md"));
        let content = format!(
            "---\nid: {id}\ndescription: \"{description}\"\nwhen_to_use: \"test\"\n---\n\nbody\n"
        );
        std::fs::write(&path, content).expect("write agent md");
    }

    #[test]
    fn role_catalog_matches_dispatch() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let registry = AgentRegistry::with_builtins();
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let root = Some(a.path());
        let mut dispatchable = Vec::new();
        for id in [
            "default",
            "coder",
            "explore",
            "researcher",
            "plan",
            "verify",
            "loop-auditor",
        ] {
            dispatchable.push(registry.resolve_spawnable(id, root).unwrap().id);
        }
        for id in ["main", "unknown", "delegate"] {
            assert!(registry.resolve_spawnable(id, root).is_none());
        }
        let mut delegate = AgentDef::new("delegate", AgentMode::SubAgent);
        delegate.source = AgentSource::User;
        registry.register(delegate);
        write_project_agent(a.path(), "only-a", "project specialist");
        write_project_agent(a.path(), "coder", "local coder");
        assert!(registry
            .resolve_spawnable("only-a", Some(b.path()))
            .is_none());
        for id in ["only-a", "delegate"] {
            dispatchable.push(registry.resolve_spawnable(id, root).unwrap().id);
        }
        dispatchable.sort();
        let advertised = registry.spawnable_agent_ids(root);
        assert_eq!(advertised, dispatchable);
    }

    #[test]
    fn role_catalog_matches_dispatch_when_user_overlay_is_unreadable() {
        let registry = AgentRegistry::with_builtins();
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("data/agents");
        let file = dir.join("coder.md");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&file, "---\nid: coder\ndescription: limited\nwhen_to_use: test\nallowed_tools: [file_read]\n---\nlimited").unwrap();
        registry.register_from_dirs(home.path(), None).unwrap();
        let limited = || {
            let role = registry.resolve_spawnable("coder", None).unwrap();
            assert_eq!(role.source, AgentSource::User);
            assert!(role.is_tool_allowed("file_read"));
            assert!(!role.is_tool_allowed("file_write"));
            assert!(!role.is_tool_allowed("bash"));
            RolePin::new(&role)
        };
        let original = limited();
        let advertised = registry
            .spawnable_roles(None)
            .into_iter()
            .find(|role| role.id == "coder")
            .unwrap();
        assert_eq!(RolePin::new(&advertised), original);
        // A non-directory is a deterministic read_dir error even as root.
        let backup = home.path().join("backup");
        std::fs::rename(&dir, &backup).unwrap();
        std::fs::write(&dir, "busy").unwrap();
        assert_eq!(limited(), original);
        std::fs::remove_file(&dir).unwrap();
        std::fs::rename(backup, &dir).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert_eq!(limited(), original);
        std::fs::remove_dir(&file).unwrap();
        std::fs::write(&file, "partial update").unwrap();
        assert_eq!(limited(), original);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(
            registry.resolve_spawnable("coder", None).unwrap().source,
            AgentSource::Builtin
        );
    }

    #[test]
    fn role_catalog_matches_dispatch_after_removing_user_override() {
        let registry = AgentRegistry::with_builtins();
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("data/agents");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("coder.md");
        let write = |body: &str, tool: &str| {
            std::fs::write(&path, format!("---\nid: coder\ndescription: custom\nwhen_to_use: test\nallowed_tools: [{tool}]\n---\n{body}")).unwrap();
        };
        let pin = || RolePin::new(&registry.resolve_spawnable("coder", None).unwrap());
        let builtin = pin();
        write("first", "file_read");
        registry.register_from_dirs(home.path(), None).unwrap();
        let user = pin();
        assert_eq!(user.source, "user");
        assert_eq!(user, pin());
        write("second", "file_read");
        assert_ne!(pin().digest, user.digest);
        write("first", "file_write");
        assert_ne!(pin().digest, user.digest);
        let project = tempfile::tempdir().unwrap();
        write_project_agent(project.path(), "coder", "project coder");
        let local = registry
            .spawnable_roles(Some(project.path()))
            .into_iter()
            .find(|r| r.id == "coder")
            .unwrap();
        assert_eq!(local.source, AgentSource::Project);
        assert_eq!(local.when_to_use.as_deref(), Some("test"));
        assert_eq!(
            RolePin::new(&local),
            RolePin::new(
                &registry
                    .resolve_spawnable("coder", Some(project.path()))
                    .unwrap()
            )
        );
        std::fs::remove_file(path).unwrap();
        assert_ne!(pin(), user);
        assert_eq!(pin(), builtin);
    }

    #[test]
    fn lookup_with_overlay_no_project_root_falls_through_to_get() {
        let registry = AgentRegistry::with_builtins();
        let resolved = registry.lookup_with_overlay("explore", None).unwrap();
        // Builtin description, not a project override.
        assert_eq!(
            resolved.description,
            "Read-only codebase exploration specialist"
        );
    }

    #[test]
    fn lookup_with_overlay_project_agent_shadows_builtin() {
        let registry = AgentRegistry::with_builtins();
        let project = tempfile::tempdir().unwrap();
        write_project_agent(project.path(), "explore", "project-tuned explore");

        let resolved = registry
            .lookup_with_overlay("explore", Some(project.path()))
            .unwrap();
        assert_eq!(resolved.description, "project-tuned explore");
        assert_eq!(resolved.source, crate::agents::types::AgentSource::Project);
    }

    #[test]
    fn lookup_with_overlay_missing_project_file_falls_through() {
        let registry = AgentRegistry::with_builtins();
        let project = tempfile::tempdir().unwrap();
        // Project dir exists but has no .aleph/agents/explore.md — fall through.
        let resolved = registry
            .lookup_with_overlay("explore", Some(project.path()))
            .unwrap();
        assert_eq!(
            resolved.description,
            "Read-only codebase exploration specialist"
        );
    }

    #[test]
    fn lookup_with_overlay_unknown_id_returns_none() {
        let registry = AgentRegistry::with_builtins();
        let project = tempfile::tempdir().unwrap();
        assert!(registry
            .lookup_with_overlay("nonexistent_agent_id", Some(project.path()))
            .is_none());
    }

    #[test]
    fn lookup_with_overlay_project_agent_does_not_pollute_global_registry() {
        // Read-only overlay — must not insert into the long-lived registry.
        let registry = AgentRegistry::with_builtins();
        let project = tempfile::tempdir().unwrap();
        write_project_agent(project.path(), "explore", "project-tuned explore");

        let _ = registry.lookup_with_overlay("explore", Some(project.path()));

        // Direct get() must still return the builtin — registry untouched.
        let global = registry.get("explore").unwrap();
        assert_eq!(
            global.description,
            "Read-only codebase exploration specialist"
        );
    }

    // --- resolve (forgiving agent_type canonicalization) -------------------

    #[test]
    fn resolve_exact_match_behaves_like_lookup() {
        let registry = AgentRegistry::with_builtins();
        // Exact, canonical ids resolve unchanged.
        for id in [
            "explore",
            "plan",
            "verify",
            "researcher",
            "coder",
            "default",
        ] {
            assert_eq!(registry.resolve(id, None).unwrap().id, id, "exact {id}");
        }
    }

    #[test]
    fn resolve_is_case_insensitive_for_builtins() {
        let registry = AgentRegistry::with_builtins();
        assert_eq!(registry.resolve("Explore", None).unwrap().id, "explore");
        assert_eq!(registry.resolve("PLAN", None).unwrap().id, "plan");
        assert_eq!(registry.resolve("  Verify ", None).unwrap().id, "verify");
    }

    #[test]
    fn resolve_maps_claude_code_aliases() {
        let registry = AgentRegistry::with_builtins();
        // The vocabulary a model trained on Claude Code naturally emits.
        assert_eq!(
            registry.resolve("general-purpose", None).unwrap().id,
            "default"
        );
        assert_eq!(
            registry.resolve("general_purpose", None).unwrap().id,
            "default"
        );
        assert_eq!(registry.resolve("planner", None).unwrap().id, "plan");
        assert_eq!(registry.resolve("verification", None).unwrap().id, "verify");
        assert_eq!(registry.resolve("explorer", None).unwrap().id, "explore");
        assert_eq!(registry.resolve("research", None).unwrap().id, "researcher");
        assert_eq!(registry.resolve("coding", None).unwrap().id, "coder");
    }

    #[test]
    fn resolve_genuinely_unknown_still_returns_none() {
        // A real typo / unknown selector must NOT be silently coerced — the
        // caller keeps surfacing the "Unknown agent_type. Available: …" error.
        let registry = AgentRegistry::with_builtins();
        assert!(registry.resolve("nonexistent_agent", None).is_none());
        assert!(registry.resolve("explorez", None).is_none());
    }

    #[test]
    fn resolve_exact_match_wins_over_alias_via_project_overlay() {
        // A project-defined `explore` is matched exactly in pass 1 and must
        // never be bypassed by the alias table.
        let registry = AgentRegistry::with_builtins();
        let project = tempfile::tempdir().unwrap();
        write_project_agent(project.path(), "explore", "project-tuned explore");
        assert_eq!(
            registry
                .resolve("explore", Some(project.path()))
                .unwrap()
                .description,
            "project-tuned explore"
        );
    }

    // This test and `plugin_subagents_are_visible_only_to_their_project`
    // both replace the process-global `PLUGIN_SUBAGENTS` wholesale via
    // `publish_plugin_subagents`. Every writer of that global in the test
    // binary — these two directly, plus every `extension::` test that goes
    // through `load_all()` → `republish_plugin_projections` (e.g.
    // `src/extension/mod.rs:1281,1299,1344,1378,1600,1722`) — holds
    // `ALEPH_HOME_TEST_GUARD` via `IsolatedAlephHome`, ONE regime
    // (`utils/paths.rs:77-82`). A `#[serial_test::serial(...)]` group here
    // would be a SECOND, non-excluding regime over the same data: it stops
    // this test racing its sibling, but not either of them racing an
    // `extension::` test's `load_all()` — and per `utils/paths.rs`'s own
    // warning, two regimes over one resource is exactly the shape that once
    // hung the whole `--lib` suite. `IsolatedAlephHome::new()` is P2.6's
    // fix for the sibling `PLUGIN_SKILL_DIRS` global, reused verbatim here.
    #[test]
    fn resolve_falls_back_to_plugin_subagents_but_registry_wins() {
        use crate::agents::types::AgentSource;
        use crate::extension::visibility::ScopeKey;
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        // Publish a unique plugin sub-agent plus one that collides with the
        // builtin `explore`. Process-global, but unique ids keep this from
        // perturbing parallel tests, and `explore` always resolves to the
        // builtin (registry wins) regardless of what is published. Both are
        // `ScopeKey::Global` — visible regardless of project root — so this
        // test stays orthogonal to the project-visibility behavior covered by
        // `plugin_subagents_are_visible_only_to_their_project`.
        let mut plugin_explore = AgentDef::new("explore", AgentMode::SubAgent);
        plugin_explore.description = "PLUGIN explore (must be shadowed)".into();
        plugin_explore.source = AgentSource::Plugin;
        publish_plugin_subagents(vec![
            PluginSubagent {
                scope_key: ScopeKey::Global,
                owner: None,
                def: AgentDef::new("plugin-delegate-xyz", AgentMode::SubAgent),
            },
            PluginSubagent {
                scope_key: ScopeKey::Global,
                owner: None,
                def: plugin_explore,
            },
        ]);

        let registry = AgentRegistry::with_builtins();

        let catalog = registry.spawnable_roles(None);
        assert!(catalog.iter().any(|a| a.id == "plugin-delegate-xyz"));
        let mut explore = catalog.iter().filter(|a| a.id == "explore");
        assert_eq!(explore.next().unwrap().source, AgentSource::Builtin);
        assert!(explore.next().is_none());

        // A new plugin-only id is delegatable via the third-pass fallback.
        assert_eq!(
            registry.resolve("plugin-delegate-xyz", None).unwrap().id,
            "plugin-delegate-xyz"
        );

        // A plugin agent NEVER shadows a builtin of the same id.
        assert_eq!(
            registry.resolve("explore", None).unwrap().description,
            "Read-only codebase exploration specialist",
            "builtin explore must win over a plugin `explore`"
        );

        // Genuinely-unknown still None even with plugins published.
        assert!(registry.resolve("no-such-agent-at-all", None).is_none());

        // The "Available agents: …" faces must offer the same set `resolve`
        // accepts — a delegatable plugin id must never be reported as
        // nonexistent — and a shadowed collision appears exactly once.
        let available = registry.available_agent_ids(None);
        assert!(
            available.contains(&"plugin-delegate-xyz".to_string()),
            "available ids must include delegatable plugin agents: {available:?}"
        );
        assert_eq!(
            available.iter().filter(|id| *id == "explore").count(),
            1,
            "a plugin id colliding with a builtin must not be listed twice"
        );
        assert!(
            available.windows(2).all(|w| w[0] <= w[1]),
            "available ids must be sorted for deterministic error text"
        );

        // Hygiene: clear the process-global for other tests.
        publish_plugin_subagents(Vec::new());
    }

    /// Face ③: a Project(p) plugin agent resolves and is listed only for a
    /// session in p. `resolve`, `available_agent_ids`, `spawnable_agent_ids`
    /// are three faces of one verb and must answer alike.
    #[test]
    fn plugin_subagents_are_visible_only_to_their_project() {
        use crate::extension::visibility::ScopeKey;
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let p = tempfile::tempdir().unwrap();
        let q = tempfile::tempdir().unwrap();
        publish_plugin_subagents(vec![
            PluginSubagent {
                scope_key: ScopeKey::project(p.path()),
                owner: None,
                def: AgentDef::new("p2-proj-agent", AgentMode::SubAgent),
            },
            PluginSubagent {
                scope_key: ScopeKey::Global,
                owner: None,
                def: AgentDef::new("p2-global-agent", AgentMode::SubAgent),
            },
        ]);
        let registry = AgentRegistry::with_builtins();

        assert!(registry.resolve("p2-proj-agent", Some(p.path())).is_some());
        assert!(registry.resolve("p2-proj-agent", Some(q.path())).is_none());
        assert!(registry
            .resolve("p2-global-agent", Some(q.path()))
            .is_some());
        // The Global-keyed agent is visible everywhere, including from the
        // project that owns the project-scoped one — `Global` is not merely
        // "the fallback outside `p`", it is unconditionally visible.
        assert!(registry
            .resolve("p2-global-agent", Some(p.path()))
            .is_some());

        let in_p = registry.available_agent_ids(Some(p.path()));
        let in_q = registry.available_agent_ids(Some(q.path()));
        assert!(in_p.contains(&"p2-proj-agent".to_string()));
        assert!(!in_q.contains(&"p2-proj-agent".to_string()));
        assert!(in_q.contains(&"p2-global-agent".to_string()));
        assert!(
            in_p.contains(&"p2-global-agent".to_string()),
            "a Global plugin agent must be listed from every project, not only \
             the ones without a project-scoped agent of their own"
        );
        assert!(
            !registry
                .spawnable_agent_ids(Some(q.path()))
                .contains(&"p2-proj-agent".to_string()),
            "spawnable and resolve must agree"
        );

        publish_plugin_subagents(Vec::new());
    }

    #[test]
    fn main_allows_hub_tools_verify_denies() {
        let agents = builtin_agents();
        let main = agents.iter().find(|a| a.id == "main").unwrap();
        let verify = agents.iter().find(|a| a.id == "verify").unwrap();

        // Hub tools are demoted to the main loop; the read-only verifier still denies them.
        let hub_tools = [
            "hub_catalog_search",
            "hub_catalog_sync",
            "hub_fetch_docs",
            "hub_resolve_spec",
            "hub_install_run",
            "hub_install_verify",
        ];
        for name in &hub_tools {
            assert!(
                main.is_tool_allowed(name),
                "main should allow hub tool: {name}"
            );
            assert!(
                !verify.is_tool_allowed(name),
                "verify (read-only) should deny hub tool: {name}"
            );
        }

        // Unrelated tools must still be allowed on main.
        assert!(main.is_tool_allowed("file_write"));
    }

    /// Drift guard: `denied_tools` is an exact-match list, so a Hub tool added to
    /// the family without being added to `verify`'s deny list would silently
    /// become reachable through its `*` allow. Derive the expectation from the
    /// single source that already enumerates the family.
    #[test]
    fn verify_denies_every_hub_tool() {
        let agents = builtin_agents();
        let verify = agents.iter().find(|a| a.id == "verify").unwrap();
        let family = crate::executor::TOOL_CATEGORIES
            .iter()
            .find(|c| c.id == "extensions_store")
            .expect("extensions_store tool category");
        assert!(!family.tools.is_empty());
        for name in family.tools {
            assert!(
                !verify.is_tool_allowed(name),
                "verify must deny every Hub tool; '{name}' is in the extensions_store group but \
                 not in verify's denied_tools"
            );
        }
    }

    #[test]
    fn loop_auditor_is_independent_and_measure_only() {
        let agents = builtin_agents();
        let auditor = agents
            .iter()
            .find(|a| a.id == "loop-auditor")
            .expect("loop-auditor builtin must exist");
        assert!(matches!(auditor.mode, AgentMode::SubAgent));
        // Independent context is the whole point of this agent.
        assert!(matches!(auditor.context_mode, ContextMode::Fresh));
        // Can measure (bash for real exit codes) and read, cannot rewrite.
        assert!(auditor.is_tool_allowed("bash"));
        assert!(auditor.is_tool_allowed("file_read"));
        // The audit/watch templates order governance_metrics probes; bash
        // cannot reach ~/.aleph/data (sandbox), so the read-only tool must be
        // reachable or the auditor fails its own standing probes.
        assert!(auditor.is_tool_allowed("governance_metrics"));
        assert!(!auditor.is_tool_allowed("file_write"));
        assert!(!auditor.is_tool_allowed("file_edit"));
        // Audit doctrine forbids network search — deny at the definition level.
        assert!(!auditor.is_tool_allowed("search"));
        assert!(!auditor.is_tool_allowed("web_fetch"));
        // SubAgent mode structurally cannot recurse.
        assert!(!auditor.is_tool_allowed("subagent"));
    }
}
