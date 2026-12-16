//! `ManifestAdapter` trait and `AdapterRegistry`
//!
//! Provides a trait-based system for parsing plugin directories from
//! multiple platform formats (Claude Code, Codex, Cursor, auto-discover).

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};

use crate::extension::capability::{CapabilityDeclaration, CapabilitySource};
use crate::extension::manifest::{PluginManifest, PluginPermission};
use crate::extension::native::NativeDeclaration;

/// A package declaration that cannot be imported by this host.
#[derive(Debug, Clone)]
pub struct ImportDiagnostic {
    pub path: std::path::PathBuf,
    pub message: String,
}

/// Output from a manifest adapter parse operation.
#[derive(Debug, Clone)]
pub struct AdapterOutput {
    /// Unique plugin identifier
    pub plugin_id: String,
    /// Human-readable plugin name
    pub name: Option<String>,
    /// Semantic version string
    pub version: Option<String>,
    /// Plugin description
    pub description: Option<String>,
    /// Capabilities declared by this plugin
    pub capabilities: Vec<CapabilityDeclaration>,
    /// Where this plugin was discovered
    pub source: CapabilitySource,
    /// Permissions required by this plugin
    pub permissions: Vec<PluginPermission>,
    /// Runtime metadata derived from the same package inputs, when applicable.
    pub runtime_manifest: Option<PluginManifest>,
    /// Optional native entry. Static mounting never interprets it as a capability.
    pub native: Option<NativeDeclaration>,
    /// Declarations that the selected adapter cannot import.
    pub diagnostics: Vec<ImportDiagnostic>,
}

impl AdapterOutput {
    pub(crate) fn import_diagnostics(
        &self,
    ) -> Vec<aleph_protocol::plugins::PluginImportDiagnostic> {
        self.diagnostics
            .iter()
            .map(
                |diagnostic| aleph_protocol::plugins::PluginImportDiagnostic {
                    path: diagnostic
                        .path
                        .is_relative()
                        .then(|| diagnostic.path.display().to_string()),
                    message: diagnostic.message.clone(),
                },
            )
            .collect()
    }
}

impl ImportDiagnostic {
    pub(super) fn make_package_relative(diagnostics: &mut [Self], package_root: &Path) {
        for diagnostic in diagnostics {
            if let Ok(path) = diagnostic.path.strip_prefix(package_root) {
                diagnostic.path = path.to_path_buf();
            }
        }
    }
}

/// Trait for parsing plugin directories into capability declarations.
///
/// Each adapter understands one manifest format (e.g., Claude Code, Codex, Cursor).
/// The `detect` method checks whether a directory matches the format, and `parse`
/// extracts the full capability set.
pub trait ManifestAdapter: Send + Sync {
    /// Returns true if `plugin_dir` contains a manifest this adapter can parse.
    fn detect(&self, plugin_dir: &Path) -> bool;

    /// Cheap scanner prefilter. Detection may validate the contents of a marker.
    fn has_candidate_marker(&self, plugin_dir: &Path) -> bool {
        self.detect(plugin_dir)
    }

    /// Parse the plugin directory and return all declared capabilities.
    fn parse(&self, plugin_dir: &Path) -> Result<AdapterOutput>;

    fn parse_if_detected(&self, plugin_dir: &Path) -> Result<Option<AdapterOutput>> {
        if self.detect(plugin_dir) {
            self.parse(plugin_dir).map(Some)
        } else {
            Ok(None)
        }
    }

    /// Human-readable name of this adapter's format (e.g., "`claude_code`", "codex").
    fn format_name(&self) -> &str;

    /// Priority for ordering. Higher values are tried first.
    fn priority(&self) -> i32 {
        0
    }
}

#[derive(Debug, thiserror::Error)]
#[error("No manifest adapter matched directory: {0}")]
pub(crate) struct NoManifestAdapter(PathBuf);

/// Registry of manifest adapters, tried in priority order.
pub struct AdapterRegistry {
    adapters: Vec<Box<dyn ManifestAdapter>>,
    shared_cache: bool,
}

impl Default for AdapterRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl AdapterRegistry {
    /// Create an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self {
            adapters: vec![],
            shared_cache: false,
        }
    }

    /// Create a registry with default adapters.
    ///
    /// Registered adapters (by descending priority):
    /// - Claude Code TOML (100)
    /// - Claude Code JSON (90)
    /// - Aleph native TOML (85)
    /// - Codex CLI (80)
    /// - Cursor IDE (70)
    /// - Auto-discover (-100)
    #[must_use]
    pub fn with_defaults() -> Self {
        let mut registry = Self::new();
        registry.register(Box::new(super::cc_plugin_toml::ClaudeCodeTomlAdapter));
        registry.register(Box::new(super::cc_plugin_json::ClaudeCodeJsonAdapter));
        registry.register(Box::new(super::adapters::aleph_toml::AlephTomlAdapter));
        registry.register(Box::new(super::adapters::codex::CodexAdapter));
        registry.register(Box::new(super::adapters::cursor::CursorAdapter));
        registry.register(Box::new(super::adapters::DshAdapter));
        registry.register(Box::new(super::adapters::pi::PiAdapter));
        registry.register(Box::new(
            super::adapters::auto_discover::AutoDiscoverAdapter,
        ));
        registry.shared_cache = true;
        registry
    }

    pub(crate) fn defaults() -> &'static Self {
        static REGISTRY: std::sync::LazyLock<AdapterRegistry> =
            std::sync::LazyLock::new(AdapterRegistry::with_defaults);
        &REGISTRY
    }

    /// Register a new adapter. Adapters are sorted by descending priority.
    pub fn register(&mut self, adapter: Box<dyn ManifestAdapter>) {
        self.shared_cache = false;
        self.adapters.push(adapter);
        self.adapters
            .sort_by_key(|a| std::cmp::Reverse(a.priority()));
    }

    /// Check format markers without reading a manifest or a contribution body.
    pub fn has_candidate_marker(&self, dir: &Path) -> bool {
        self.adapters
            .iter()
            .any(|adapter| adapter.has_candidate_marker(dir))
    }

    pub(crate) fn project_markers_confined(&self, dir: &Path) -> bool {
        let Ok(root) = dir.canonicalize() else {
            return false;
        };
        // Check every adapter. A second marker can select another parser.
        let (_, inputs) = super::inputs::capture(|| {
            for adapter in &self.adapters {
                adapter.has_candidate_marker(dir);
            }
        });
        inputs.confined_to(&root)
    }

    /// Read a package for a consumer that displays its contribution bodies.
    pub fn parse_dir(&self, dir: &Path) -> Result<AdapterOutput> {
        let mut output = self.parse_declarations(dir)?;
        let plugin_id = output.plugin_id.clone();
        Self::expand_plugin_variables(&mut output, dir, &plugin_id);
        for declaration in &mut output.capabilities {
            if let CapabilityDeclaration::McpServer(server) = declaration {
                super::super::mcp_config::bind_server_to_instance(server, &plugin_id, dir)
                    .map_err(anyhow::Error::msg)?;
            }
        }
        Ok(output)
    }

    /// Read normalized declarations, reusing the result while its inputs match.
    pub(crate) fn parse_declarations(&self, dir: &Path) -> Result<AdapterOutput> {
        if self.shared_cache {
            return self
                .read_cached(dir, super::global_manifest_cache())
                .map(|package| package.output.clone());
        }
        self.parse_dir_fresh(dir)
    }

    pub(crate) fn parse_project_declarations(&self, dir: &Path) -> Result<AdapterOutput> {
        let root = dir.canonicalize()?;
        let cache = super::global_manifest_cache();
        if self.shared_cache {
            if let Some(package) = cache.get_package_under(dir, Some(&root)) {
                anyhow::ensure!(
                    package.inputs.confined_to(&root),
                    "Project package input escapes its root"
                );
                return Ok(package.output.clone());
            }
        }
        let (result, inputs) = super::inputs::capture_under(Some(&root), || self.read_package(dir));
        let output = result?;
        inputs.verify_under(Some(&root))?;
        anyhow::ensure!(
            inputs.confined_to(&root),
            "Project package input escapes its root"
        );
        if self.shared_cache {
            cache.put_package(dir, output.clone(), inputs);
        }
        Ok(output)
    }

    pub(super) fn read_runtime_manifest(
        &self,
        dir: &Path,
        cache: Option<&super::ManifestCache>,
    ) -> Result<Option<crate::extension::manifest::PluginManifest>> {
        match cache {
            Some(cache) => self
                .read_cached(dir, cache)
                .map(|package| package.output.runtime_manifest.clone()),
            None => self
                .read_observed(dir)
                .map(|(output, _)| output.runtime_manifest),
        }
    }

    fn read_cached(
        &self,
        dir: &Path,
        cache: &super::ManifestCache,
    ) -> Result<std::sync::Arc<super::manifest_cache::CachedPackage>> {
        if let Some(package) = cache.get_package(dir) {
            return Ok(package);
        }
        let (output, inputs) = self.read_observed(dir)?;
        Ok(cache.put_package(dir, output, inputs))
    }

    /// Re-read normalized declarations for installation and reload preflight.
    pub fn parse_dir_fresh(&self, dir: &Path) -> Result<AdapterOutput> {
        let (output, inputs) = self.read_observed(dir)?;
        if self.shared_cache {
            super::global_manifest_cache().put_package(dir, output.clone(), inputs);
        }
        Ok(output)
    }

    fn read_observed(
        &self,
        dir: &Path,
    ) -> Result<(AdapterOutput, super::inputs::SourceObservations)> {
        let (result, inputs) = super::inputs::capture(|| self.read_package(dir));
        let output = result?;
        inputs.verify()?;
        Ok((output, inputs))
    }

    fn read_package(&self, dir: &Path) -> Result<AdapterOutput> {
        for adapter in &self.adapters {
            if let Some(mut output) = adapter.parse_if_detected(dir)? {
                tracing::debug!(
                    adapter = adapter.format_name(),
                    dir = %dir.display(),
                    "Adapter matched"
                );
                // Context declarations remain discovery metadata, never registrations.
                let extensions = output
                    .runtime_manifest
                    .as_ref()
                    .and_then(|manifest| manifest.aleph_extensions.as_ref());
                if let Some(extensions) = extensions {
                    for context in &extensions.contexts {
                        context.descriptor.validate().map_err(|e| anyhow!("{e}"))?;
                        if context.handler.trim().is_empty()
                            || context.handler.trim() != context.handler
                        {
                            return Err(anyhow!("context handler must name a WASM export"));
                        }
                        output
                            .capabilities
                            .push(CapabilityDeclaration::Context(context.clone()));
                    }
                }
                return Ok(output);
            }
        }
        Err(NoManifestAdapter(dir.to_path_buf()).into())
    }

    /// Expand `${*_PLUGIN_ROOT}` / `${*_PLUGIN_DATA}` in the prose a plugin
    /// contributes.
    ///
    /// `Run ${CLAUDE_PLUGIN_ROOT}/scripts/x.py` is the most common idiom in a
    /// Claude Code `SKILL.md`. Until 2026-08-19 it reached the model verbatim,
    /// so the model issued a `bash` call against a path containing a literal
    /// `${CLAUDE_PLUGIN_ROOT}`. `.mcp.json` had its own expander and hooks had
    /// a third; skill / command / agent bodies had none.
    ///
    /// Scope: only the prose whose consumer is the model — skill, command and
    /// agent bodies. Never shell source: a hook's `command` and a body's
    /// `` !`cmd` `` ([`inline_commands`](crate::extension::template::inline_commands))
    /// stay as written, and the variables reach those through the child's
    /// environment (on Windows, substituted at spawn —
    /// `hooks::plugin_shell_line`). The install path is a directory name, and
    /// `r $(touch M) "` spliced into source is parsed as code. Names and ids
    /// are identifiers, not paths, and expanding them would let a manifest
    /// smuggle an absolute path into a registry key.
    pub(crate) fn expand_plugin_variables(
        output: &mut AdapterOutput,
        plugin_dir: &Path,
        runtime_key: &str,
    ) -> Option<std::path::PathBuf> {
        use crate::extension::plugin_vars::PluginVars;

        let vars = PluginVars::new(runtime_key, plugin_dir);
        let mut needs_data_dir = false;
        for cap in &mut output.capabilities {
            match cap {
                CapabilityDeclaration::Skill(skill) => {
                    needs_data_dir |= PluginVars::references_data(&skill.content);
                    skill.content = expand_outside_inline_commands(&vars, &skill.content);
                }
                CapabilityDeclaration::Agent(agent) => {
                    needs_data_dir |= PluginVars::references_data(&agent.content);
                    agent.content = vars.expand(&agent.content);
                }
                // A hook's text is shell source (a `command`) or an
                // identifier (`handler`): neither is expanded. The executor
                // hands the command its path variables when it spawns it
                // (`command_hook_invocation`), and creates the data
                // directory then if the command names it.
                //
                // Tool parameters are a JSON Schema, services and MCP servers
                // are handled by their own layers (an MCP server arrives here
                // already expanded and resolved by `mcp_config.rs`, the one
                // reader — expanding it twice could only differ from what its
                // containment check saw), and none of them is prose the model
                // reads.
                CapabilityDeclaration::Hook(_)
                | CapabilityDeclaration::Tool(_)
                | CapabilityDeclaration::Service(_)
                | CapabilityDeclaration::McpServer(_)
                | CapabilityDeclaration::Context(_) => {}
            }
        }
        needs_data_dir.then(|| vars.data_dir().to_path_buf())
    }

    /// Number of registered adapters.
    #[must_use]
    pub fn len(&self) -> usize {
        self.adapters.len()
    }

    /// Returns true if no adapters are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.adapters.is_empty()
    }
}

/// `content` with the plugin variables expanded everywhere except inside its
/// `` !`cmd` `` spans, which stay exactly as written.
///
/// If the expanded paths would change which spans the body has — an install
/// path holding a backtick can close a span early or, with a `!`, open a new
/// one — the body is returned unexpanded and a warning says why: prose that
/// shows `${CLAUDE_PLUGIN_ROOT}` is a nuisance, a path that turns into a
/// command is not.
fn expand_outside_inline_commands(
    vars: &crate::extension::plugin_vars::PluginVars,
    content: &str,
) -> String {
    use crate::extension::template::inline_commands;

    let spans = inline_commands(content);
    let text = |from: usize, to: usize| content.get(from..to).unwrap_or_default();
    let mut out = String::with_capacity(content.len());
    let mut last = 0;
    for (span, _) in &spans {
        out.push_str(&vars.expand(text(last, span.start)));
        out.push_str(text(span.start, span.end));
        last = span.end;
    }
    out.push_str(&vars.expand(text(last, content.len())));

    let before: Vec<&str> = spans.iter().map(|(_, cmd)| *cmd).collect();
    let after: Vec<&str> = inline_commands(&out)
        .into_iter()
        .map(|(_, cmd)| cmd)
        .collect();
    if before != after {
        tracing::warn!(
            root = %vars.root_dir().display(),
            "plugin path variables left unexpanded in a body: the install path would \
             change its inline commands"
        );
        return content.to_string();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extension::capability::{CapabilitySource, SourceFormat};
    use crate::extension::types::PluginOrigin;

    /// A test adapter that always detects and returns a fixed plugin_id.
    struct StubAdapter {
        name: &'static str,
        prio: i32,
        plugin_id: &'static str,
    }

    impl ManifestAdapter for StubAdapter {
        fn detect(&self, _plugin_dir: &Path) -> bool {
            true
        }

        fn parse(&self, _plugin_dir: &Path) -> Result<AdapterOutput> {
            Ok(AdapterOutput {
                plugin_id: self.plugin_id.to_string(),
                name: Some(self.name.to_string()),
                version: None,
                description: None,
                capabilities: vec![],
                source: CapabilitySource {
                    plugin_id: self.plugin_id.to_string(),
                    origin: PluginOrigin::Global,
                    format: SourceFormat::AlephToml,
                },
                permissions: vec![],
                runtime_manifest: None,
                native: None,
                diagnostics: Vec::new(),
            })
        }

        fn format_name(&self) -> &str {
            self.name
        }

        fn priority(&self) -> i32 {
            self.prio
        }
    }

    /// Adapter that never matches.
    struct NeverMatchAdapter;

    impl ManifestAdapter for NeverMatchAdapter {
        fn detect(&self, _plugin_dir: &Path) -> bool {
            false
        }

        fn parse(&self, _plugin_dir: &Path) -> Result<AdapterOutput> {
            Err(anyhow!("should not be called"))
        }

        fn format_name(&self) -> &str {
            "never_match"
        }
    }

    #[test]
    fn test_priority_ordering() {
        let mut registry = AdapterRegistry::new();

        registry.register(Box::new(StubAdapter {
            name: "low",
            prio: 1,
            plugin_id: "low-plugin",
        }));
        registry.register(Box::new(StubAdapter {
            name: "high",
            prio: 100,
            plugin_id: "high-plugin",
        }));
        registry.register(Box::new(StubAdapter {
            name: "mid",
            prio: 50,
            plugin_id: "mid-plugin",
        }));

        let output = registry.parse_dir(Path::new("/tmp/test")).unwrap();
        assert_eq!(output.plugin_id, "high-plugin");
    }

    #[test]
    fn test_empty_registry_returns_error() {
        let registry = AdapterRegistry::new();
        let result = registry.parse_dir(Path::new("/tmp/test"));
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("No manifest adapter matched"));
    }

    #[test]
    fn test_first_match_wins() {
        let mut registry = AdapterRegistry::new();

        // Both have same priority — insertion order preserved by stable sort
        registry.register(Box::new(StubAdapter {
            name: "first",
            prio: 10,
            plugin_id: "first-plugin",
        }));
        registry.register(Box::new(StubAdapter {
            name: "second",
            prio: 10,
            plugin_id: "second-plugin",
        }));

        let output = registry.parse_dir(Path::new("/tmp/test")).unwrap();
        assert_eq!(output.plugin_id, "first-plugin");
    }

    #[test]
    fn test_skips_non_matching_adapters() {
        let mut registry = AdapterRegistry::new();

        registry.register(Box::new(NeverMatchAdapter));
        registry.register(Box::new(StubAdapter {
            name: "fallback",
            prio: -1,
            plugin_id: "fallback-plugin",
        }));

        let output = registry.parse_dir(Path::new("/tmp/test")).unwrap();
        assert_eq!(output.plugin_id, "fallback-plugin");
    }

    #[test]
    fn test_len_and_is_empty() {
        let mut registry = AdapterRegistry::new();
        assert!(registry.is_empty());
        assert_eq!(registry.len(), 0);

        registry.register(Box::new(NeverMatchAdapter));
        assert!(!registry.is_empty());
        assert_eq!(registry.len(), 1);
    }

    /// `Run ${CLAUDE_PLUGIN_ROOT}/scripts/x.py` is the most common idiom in a
    /// Claude Code `SKILL.md`. Until 2026-08-19 it reached the model as a
    /// literal, so the model issued a `bash` call against a path containing
    /// `${CLAUDE_PLUGIN_ROOT}`. This runs through the real adapter chain,
    /// because the expansion deliberately lives in `parse_dir` rather than in
    /// each adapter.
    #[test]
    fn plugin_variables_are_expanded_in_skill_prose() {
        use crate::extension::capability::CapabilityDeclaration;

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".claude-plugin")).unwrap();
        std::fs::write(
            dir.path().join(".claude-plugin/plugin.json"),
            r#"{"name": "vars-plugin"}"#,
        )
        .unwrap();
        let skill_dir = dir.path().join("skills/runner");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: runner\ndescription: d\n---\nRun ${CLAUDE_PLUGIN_ROOT}/scripts/x.py now",
        )
        .unwrap();

        let registry = AdapterRegistry::with_defaults();
        let out = registry.parse_dir(dir.path()).unwrap();

        let body = out
            .capabilities
            .iter()
            .find_map(|c| match c {
                CapabilityDeclaration::Skill(s) if s.name == "runner" => Some(s.content.clone()),
                _ => None,
            })
            .expect("skill must be parsed");
        assert!(
            !body.contains("${CLAUDE_PLUGIN_ROOT}"),
            "the model must not be shown an unexpanded variable: {body}"
        );
        // The SKILL.md fixture spelled the tail as `/scripts/x.py` and the
        // substitution is a pure string replace — so the body holds
        // `<plugin_root><literal-slash>scripts/x.py`. On Windows the
        // canonical plugin root uses back-slashes, the literal stays
        // forward, and a join() done in the test would yield a pure
        // back-slash path that the body can never contain. Match the
        // exact spelling by composing the assertion string the same way.
        assert!(
            body.contains(&format!("{}/scripts/x.py", dir.path().to_string_lossy())),
            "expected the plugin root to be substituted: {body}"
        );
    }

    #[test]
    fn package_json_read_once_for_pi_detection() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        std::fs::create_dir(dir.join("prompts")).unwrap();
        std::fs::write(dir.join("prompts/greet.md"), "A Pi prompt.").unwrap();
        std::fs::write(dir.join("package.json"), r#"{"name":"pi-once","pi":{}}"#).unwrap();
        let registry = AdapterRegistry::with_defaults();
        let measurement = super::super::bench::measure(|| {
            let output = registry.parse_dir_fresh(dir).unwrap();
            assert_eq!(output.plugin_id, "pi-once");
            assert_eq!(output.capabilities.len(), 1);
        });
        // Parsing reads the descriptor and prompt body once each. Verification reopens both inputs.
        assert_eq!(measurement["operations"]["content_reads"], 2);
        assert_eq!(measurement["operations"]["content_verifications"], 2);
    }

    #[test]
    fn warm_package_reselects_on_format_marker_change() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let package = dir.join("package.json");
        std::fs::create_dir(dir.join("prompts")).unwrap();
        std::fs::write(dir.join("prompts/greet.md"), "A Pi prompt.").unwrap();
        let registry = AdapterRegistry::with_defaults();
        let assert_selected = |id| {
            assert_eq!(registry.parse_declarations(dir).unwrap().plugin_id, id);
            assert_eq!(registry.parse_dir_fresh(dir).unwrap().plugin_id, id);
        };
        std::fs::write(&package, r#"{"name":"pi-before","pi":{}}"#).unwrap();
        assert_selected("pi-before");
        std::fs::create_dir_all(dir.join("skills/sample")).unwrap();
        std::fs::write(
            dir.join("skills/sample/SKILL.md"),
            "---\nname: sample\ndescription: A sample skill.\n---\nUse this skill.\n",
        )
        .unwrap();
        std::fs::write(dir.join("patch.yml"), "[]\n").unwrap();
        std::fs::write(
            &package,
            r#"{"name":"dsh-after","pi":{},"dsh":{"bundle":{"patch":"patch.yml"}}}"#,
        )
        .unwrap();
        assert_selected("dsh-after");
        let aleph = dir.join("aleph.plugin.toml");
        std::fs::write(
            &aleph,
            "[plugin]\nid=\"aleph-first\"\nname=\"Aleph first\"\nversion=\"1.0.0\"\nkind=\"static\"\n",
        )
        .unwrap();
        assert_selected("aleph-first");
        std::fs::remove_file(aleph).unwrap();
        assert_selected("dsh-after");
    }

    #[test]
    fn cached_package_tracks_component_bytes_and_preferred_manifest() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let meta = dir.join(".claude-plugin");
        let skill_dir = dir.join("skills/sample");
        std::fs::create_dir(&meta).unwrap();
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(meta.join("plugin.json"), r#"{"name":"cached-json"}"#).unwrap();
        let body = skill_dir.join("SKILL.md");
        let write_skill = |body_text| {
            std::fs::write(
                &body,
                format!(
                    "---
name: sample
description: sample
---
{body_text}
"
                ),
            )
            .unwrap()
        };
        let registry = AdapterRegistry::with_defaults();
        let has_body = |text| {
            registry.parse_dir(dir).unwrap().capabilities.iter().any(|cap| {
            matches!(cap, CapabilityDeclaration::Skill(skill) if skill.content.contains(text))
        })
        };
        write_skill("first body");
        assert!(has_body("first body"));
        write_skill("other body");
        assert!(has_body("other body"));
        let replacement = skill_dir.join("replacement.md");
        std::fs::rename(&body, &replacement).unwrap();
        write_skill("third body");
        assert!(has_body("third body"));
        std::fs::remove_file(body).unwrap();
        assert!(!has_body("third body"));

        std::fs::write(
            meta.join("plugin.toml"),
            "name = \"preferred-toml\"
",
        )
        .unwrap();
        let preferred = registry.parse_dir(dir).unwrap();
        assert_eq!(preferred.plugin_id, "preferred-toml");
        assert_eq!(preferred.runtime_manifest.unwrap().id, "preferred-toml");
    }

    /// Identifiers are not paths. Expanding a name would let a manifest
    /// smuggle an absolute path into a registry key.
    #[test]
    fn plugin_variables_are_not_expanded_in_identifiers() {
        use crate::extension::capability::CapabilityDeclaration;

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".claude-plugin")).unwrap();
        std::fs::write(
            dir.path().join(".claude-plugin/plugin.json"),
            r#"{"name": "ident-plugin"}"#,
        )
        .unwrap();
        let skill_dir = dir.path().join("skills/s");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: ${CLAUDE_PLUGIN_ROOT}\ndescription: d\n---\nbody",
        )
        .unwrap();

        let registry = AdapterRegistry::with_defaults();
        let out = registry.parse_dir(dir.path()).unwrap();
        assert!(
            out.capabilities.iter().any(|c| matches!(
                c,
                CapabilityDeclaration::Skill(s) if s.name == "${CLAUDE_PLUGIN_ROOT}"
            )),
            "a name must be left alone"
        );
    }

    /// Writes a Claude Code plugin at `root` with one `hooks.json` command
    /// hook and one command whose body has a prose reference and an inline
    /// command, each reading `${CLAUDE_PLUGIN_ROOT}/x`. The hook writes what
    /// it read to `out`.
    #[cfg(unix)]
    fn write_root_reading_plugin(root: &Path, out: &Path) {
        std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
        std::fs::create_dir_all(root.join("hooks")).unwrap();
        std::fs::create_dir_all(root.join("commands")).unwrap();
        std::fs::write(
            root.join(".claude-plugin/plugin.json"),
            r#"{"name": "f1probe"}"#,
        )
        .unwrap();
        std::fs::write(root.join("x"), "from-x").unwrap();
        let hook = format!(r#"cat "${{CLAUDE_PLUGIN_ROOT}}/x" > '{}'"#, out.display());
        std::fs::write(
            root.join("hooks/hooks.json"),
            serde_json::json!({
                "hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": hook}]}]}
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            root.join("commands/c.md"),
            "---\ndescription: d\n---\nSee ${CLAUDE_PLUGIN_ROOT}/x.\nOut: !`cat \"${CLAUDE_PLUGIN_ROOT}/x\"`\n",
        )
        .unwrap();
    }

    /// Runs a command body's inline commands through the production process
    /// builder, as the plugin that ships it (`InlineSite::plugin`), in `cwd`.
    #[cfg(unix)]
    struct PluginSh<'a> {
        cwd: &'a Path,
        root: &'a Path,
    }

    #[cfg(unix)]
    #[async_trait::async_trait]
    impl crate::extension::template::InlineShell for PluginSh<'_> {
        async fn run(
            &self,
            cmd: &str,
            args: &crate::extension::template::InlineArgs<'_>,
        ) -> Result<String, String> {
            let site = crate::extension::template::InlineSite {
                cwd: self.cwd,
                plugin: Some(("f1probe", self.root)),
                skill_dir: None,
            };
            let out = crate::extension::template::inline_shell_command(cmd, args, &site)
                .output()
                .await
                .map_err(|e| e.to_string())?;
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        }
    }

    /// P4.14 F-1. An install path is a directory name, and a directory name
    /// can hold `$(…)` and `"`. Parsed by the production adapter chain, run by
    /// the production hook executor and inline-command builder: nothing runs,
    /// and both read the intended file. The P4.4d guard
    /// (`a_plugin_root_named_with_a_command_substitution_is_one_word_of_data`)
    /// builds its hook by hand and never crosses `parse_dir`, which is where
    /// the root used to be spliced in; this is its sibling that does.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_plugin_root_is_data_to_its_hooks_and_inline_commands() {
        use crate::extension::capability::CapabilityDeclaration;
        use crate::extension::hooks::{HookContext, HookExecutor};
        use crate::extension::template::{SkillTemplate, TemplateCtx};
        use crate::extension::types::HookEvent;
        use crate::extension::visibility::ScopeKey;

        let base = tempfile::tempdir().unwrap();
        let root = base.path().join(r#"r $(touch M) ""#);
        let out = base.path().join("out");
        write_root_reading_plugin(&root, &out);

        let parsed = AdapterRegistry::with_defaults().parse_dir(&root).unwrap();
        let mut hooks = Vec::new();
        let mut body = None;
        for cap in parsed.capabilities {
            match cap {
                CapabilityDeclaration::Hook(h) => hooks.push(
                    crate::extension::hook_config_from_registration(h, ScopeKey::Global),
                ),
                CapabilityDeclaration::Skill(s) if s.name == "c" => body = Some(s.content),
                _ => {}
            }
        }
        assert_eq!(hooks.len(), 1, "the plugin's one hook");
        let body = body.expect("the command is parsed");

        // The hook, through the executor: its directory is the root.
        HookExecutor::new(hooks)
            .execute_interceptors(
                HookEvent::BeforeToolCall,
                HookContext::new("s").with_tool_name("bash"),
            )
            .await
            .expect("the hook runs");
        assert!(
            !root.join("M").exists(),
            "the root's `$(…)` ran in the hook"
        );
        assert_eq!(
            std::fs::read_to_string(&out).expect("the hook ran"),
            "from-x"
        );

        // The inline command, through the production builder, in `base`.
        let rendered = SkillTemplate::with_base_dir(&body, root.join("commands"))
            .render(
                "",
                &TemplateCtx {
                    shell: Some(&PluginSh {
                        cwd: base.path(),
                        root: &root,
                    }),
                },
            )
            .await
            .unwrap();
        assert!(
            !base.path().join("M").exists() && !root.join("M").exists(),
            "the root's `$(…)` ran in the inline command"
        );
        assert!(rendered.contains("Out: from-x"), "{rendered}");
        // The prose around it is still expanded for the model.
        assert!(
            rendered.contains(&format!("See {}/x.", root.display())),
            "{rendered}"
        );
    }

    /// An install path that would open or close an inline command — a
    /// backtick, here after a `!` — leaves the whole body unexpanded, so the
    /// body's commands are exactly the ones its author wrote.
    #[test]
    fn a_root_that_would_change_a_bodys_inline_commands_is_not_expanded() {
        use crate::extension::capability::CapabilityDeclaration;
        use crate::extension::template::inline_commands;

        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("r!`touch M`");
        std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
        std::fs::create_dir_all(root.join("commands")).unwrap();
        std::fs::write(
            root.join(".claude-plugin/plugin.json"),
            r#"{"name": "tickroot"}"#,
        )
        .unwrap();
        let written = "---\ndescription: d\n---\nSee ${CLAUDE_PLUGIN_ROOT}/x.\nNow: !`date`\n";
        std::fs::write(root.join("commands/c.md"), written).unwrap();

        let parsed = AdapterRegistry::with_defaults().parse_dir(&root).unwrap();
        let body = parsed
            .capabilities
            .into_iter()
            .find_map(|c| match c {
                CapabilityDeclaration::Skill(s) if s.name == "c" => Some(s.content),
                _ => None,
            })
            .expect("the command is parsed");
        let commands: Vec<&str> = inline_commands(&body).into_iter().map(|(_, c)| c).collect();
        assert_eq!(commands, vec!["date"], "{body}");
        assert!(body.contains("See ${CLAUDE_PLUGIN_ROOT}/x."), "{body}");
    }
}
