//! Claude Code's component fields are a union, not a path.
//!
//! In `.claude-plugin/plugin.json` (and its TOML twin) each of `skills`,
//! `commands`, `agents`, `hooks` and `mcpServers` accepts more than one shape:
//! a path string, an array of paths, or — for `hooks` and `mcpServers` — the
//! configuration inlined as an object. Two of Anthropic's own plugin manifests
//! use the inline `mcpServers` form.
//!
//! Aleph declared all five as `Option<String>` until 2026-08-19. `serde` does
//! not degrade on a type mismatch: it fails the *whole* struct, so
//! `parse_cc_plugin_json_content` returned `invalid_manifest` and the plugin
//! landed in the registry with `PluginStatus::Error` and **zero**
//! capabilities. Not silent — `mod.rs` warns and gives it a visible row — but
//! all-or-nothing, and it failed loudest for the multi-component plugins most
//! worth having.
//!
//! Claude Code is deliberately lenient at the top level so a newer manifest
//! never bricks an older client. This module is Aleph's half of that contract.
//!
//! # The inline arms need consumers, not just deserializers
//!
//! Widening the type alone would convert a loud "manifest rejected" into a
//! quiet "loaded, 6 skills, zero MCP servers" — strictly worse by this repo's
//! own criteria. So each arm here resolves through a real parser:
//! `parse_hooks_content` and `parse_mcp_config_content` exist for exactly this
//! reason.

use std::path::Path;

use anyhow::Result;
use serde::Deserialize;

use super::{adapter::ImportDiagnostic, inputs, parsers};
use crate::extension::capability::CapabilityDeclaration;

/// One of Claude Code's accepted shapes for a component field.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ComponentSource {
    /// A single path, relative to the plugin root.
    Path(String),
    /// Several paths.
    Paths(Vec<String>),
    /// The configuration inlined. Only `hooks` and `mcpServers` define a
    /// meaning for this; for the other three it is reported and skipped rather
    /// than guessed at.
    Inline(serde_json::Value),
}

impl ComponentSource {
    /// The paths this field names, if any. Empty for the inline form.
    #[must_use]
    pub fn paths(&self) -> Vec<&str> {
        match self {
            Self::Path(p) => vec![p.as_str()],
            Self::Paths(ps) => ps.iter().map(String::as_str).collect(),
            Self::Inline(_) => Vec::new(),
        }
    }

    /// The inlined configuration, if this field carries one.
    #[must_use]
    pub const fn inline(&self) -> Option<&serde_json::Value> {
        match self {
            Self::Inline(v) => Some(v),
            _ => None,
        }
    }
}

pub(super) fn unprojected_settings(
    root: &Path,
    manifest_path: &str,
    manifest_has_settings: bool,
) -> Vec<ImportDiagnostic> {
    [
        (manifest_has_settings, manifest_path),
        (inputs::is_file(root.join("settings.json")), "settings.json"),
    ]
    .into_iter()
    .filter_map(|(present, path)| {
        present.then(|| ImportDiagnostic {
            path: path.into(),
            message: "Claude Code host settings are not imported".into(),
        })
    })
    .collect()
}

/// Resolve a directory-shaped component field (`skills` / `commands` /
/// `agents`) using `parse` for each named path.
///
/// `default_rel` is used when the field is absent, preserving the
/// convention-over-configuration default.
pub fn resolve_dirs(
    field: Option<&ComponentSource>,
    default_rel: &str,
    plugin_dir: &Path,
    plugin_id: &str,
    field_name: &str,
    parse: impl Fn(&Path, &str, &str) -> Result<Vec<CapabilityDeclaration>>,
) -> Result<Vec<CapabilityDeclaration>> {
    let Some(field) = field else {
        return parse(plugin_dir, default_rel, plugin_id);
    };
    if let Some(inline) = field.inline() {
        // Claude Code's record form for `commands`
        // (`{name: {source|content}}`) has no Aleph consumer yet. Say so —
        // a plugin that loads with a component silently missing is the
        // failure this module exists to avoid.
        tracing::warn!(
            plugin = %plugin_id,
            field = field_name,
            keys = inline.as_object().map_or(0, serde_json::Map::len),
            "inline object form for this component field is not supported — component skipped"
        );
        return Ok(Vec::new());
    }
    let mut caps = Vec::new();
    for rel in field.paths() {
        caps.extend(parse(plugin_dir, rel, plugin_id)?);
    }
    Ok(caps)
}

/// Resolve the `hooks` field: path(s), or hooks configuration inlined.
pub fn resolve_hooks(
    field: Option<&ComponentSource>,
    plugin_dir: &Path,
    plugin_id: &str,
) -> Result<Vec<CapabilityDeclaration>> {
    let Some(field) = field else {
        return parsers::parse_hooks_file(plugin_dir, "hooks/hooks.json", plugin_id);
    };
    if let Some(inline) = field.inline() {
        return parsers::parse_hooks_content(&inline.to_string(), plugin_dir, plugin_id);
    }
    let mut caps = Vec::new();
    for rel in field.paths() {
        caps.extend(parsers::parse_hooks_file(plugin_dir, rel, plugin_id)?);
    }
    Ok(caps)
}

/// Resolve the `mcpServers` field: path(s), or server configuration inlined.
pub fn resolve_mcp_servers(
    field: Option<&ComponentSource>,
    plugin_dir: &Path,
    plugin_id: &str,
) -> Result<Vec<CapabilityDeclaration>> {
    let Some(field) = field else {
        return parsers::parse_mcp_config_file(plugin_dir, ".mcp.json", plugin_id);
    };
    if let Some(inline) = field.inline() {
        return parsers::parse_mcp_config_content(&inline.to_string(), plugin_dir, plugin_id);
    }
    let mut caps = Vec::new();
    for rel in field.paths() {
        caps.extend(parsers::parse_mcp_config_file(plugin_dir, rel, plugin_id)?);
    }
    // Two files may not declare one server: the row counts capabilities and
    // the mount keys them by server id, so a repeat would be counted twice
    // and started once.
    let mut seen = std::collections::HashSet::new();
    for cap in &caps {
        if let CapabilityDeclaration::McpServer(server) = cap {
            if !seen.insert(server.id.as_str()) {
                anyhow::bail!(
                    "MCP server '{}' is declared by more than one mcpServers file",
                    server.id
                );
            }
        }
    }
    Ok(caps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_settings_diagnostics_keep_static_components() {
        use crate::extension::capability::SourceFormat;
        use crate::extension::manifest::adapter::AdapterRegistry;

        for (manifest, content) in [
            (
                ".claude-plugin/plugin.json",
                r#"{"name":"example","settings":{"agent":"ignored"},"agents":["./review.md","../outside.md"]}"#,
            ),
            (
                ".claude-plugin/plugin.toml",
                "name = 'example'\nagents = ['./review.md', '../outside.md']\n[settings]\nagent = 'ignored'\n",
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("plugin");
            std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
            std::fs::write(root.join(manifest), content).unwrap();
            std::fs::write(root.join("settings.json"), "not parsed by Aleph").unwrap();
            std::fs::write(root.join("review.md"), "---\nname: review\n---\nReview the change.").unwrap();
            std::fs::write(temp.path().join("outside.md"), "---\nname: outside\n---\nOutside.").unwrap();

            let output = AdapterRegistry::with_defaults().parse_dir_fresh(&root).unwrap();
            assert_eq!(output.source.format, SourceFormat::ClaudeCode);
            assert!(matches!(output.capabilities.as_slice(), [CapabilityDeclaration::Agent(agent)] if agent.name == "review"));
            assert_eq!(
                output.diagnostics.iter().map(|item| item.path.as_path()).collect::<Vec<_>>(),
                [Path::new(manifest), Path::new("settings.json")],
            );
        }
    }

    #[test]
    fn every_claude_code_shape_deserializes() {
        let single: ComponentSource = serde_json::from_str(r#""./skills""#).unwrap();
        assert_eq!(single.paths(), vec!["./skills"]);

        let many: ComponentSource = serde_json::from_str(r#"["./a", "./b"]"#).unwrap();
        assert_eq!(many.paths(), vec!["./a", "./b"]);

        let inline: ComponentSource =
            serde_json::from_str(r#"{"srv": {"command": "node"}}"#).unwrap();
        assert!(inline.paths().is_empty());
        assert!(inline.inline().is_some());
    }

    /// The inline `mcpServers` form is the one real Anthropic manifests use,
    /// and it must produce actual server capabilities — not merely parse.
    #[test]
    fn an_inline_mcp_object_registers_servers() {
        let dir = tempfile::tempdir().unwrap();
        let field: ComponentSource =
            serde_json::from_str(r#"{"chrome": {"command": "npx", "args": ["-y", "x"]}}"#).unwrap();
        let caps = resolve_mcp_servers(Some(&field), dir.path(), "p").unwrap();
        assert_eq!(
            caps.len(),
            1,
            "inline mcpServers must reach parse_mcp_config_content"
        );
    }

    #[test]
    fn one_server_declared_by_two_files_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["a.json", "b.json"] {
            std::fs::write(
                dir.path().join(file),
                r#"{"mcpServers":{"srv":{"command":"npx"}}}"#,
            )
            .unwrap();
        }
        let field: ComponentSource = serde_json::from_str(r#"["a.json", "b.json"]"#).unwrap();
        let err = resolve_mcp_servers(Some(&field), dir.path(), "p").unwrap_err();
        assert!(err.to_string().contains("plugin:p/srv"), "{err}");
    }

    /// An unsupported inline form must not look like "the author declared
    /// none" — the warning is the whole difference between a loud gap and a
    /// silent one.
    #[test]
    fn an_unsupported_inline_form_yields_nothing_rather_than_guessing() {
        let dir = tempfile::tempdir().unwrap();
        let field: ComponentSource =
            serde_json::from_str(r#"{"review": {"content": "x"}}"#).unwrap();
        let caps = resolve_dirs(
            Some(&field),
            "commands",
            dir.path(),
            "p",
            "commands",
            parsers::parse_commands_dir,
        )
        .unwrap();
        assert!(caps.is_empty());
    }
}
