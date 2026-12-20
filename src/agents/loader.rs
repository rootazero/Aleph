//! Filesystem agent loader for P2 Stage E.
//!
//! Loads `AgentDef` definitions from markdown files with YAML frontmatter:
//!   - Project tier: `<project>/.aleph/agents/*.md`  (highest precedence)
//!   - User tier:    `~/.aleph/data/agents/*.md`
//!   - Builtin tier: `crate::agents::registry::builtin_agents()` (lowest precedence)

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::de::{self, Visitor};
use serde::Deserialize;

use crate::agents::types::{AgentDef, AgentMode, AgentSource};

#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum LoaderError {
    #[error("malformed frontmatter in {path}: {source}")]
    Frontmatter {
        path: PathBuf,
        #[source]
        source: crate::yaml::Error,
    },

    #[error("missing closing '---' delimiter in {path}")]
    MissingDelimiter { path: PathBuf },

    #[error("file stem '{stem}' does not match agent id '{id}' in {path}")]
    IdMismatch {
        path: PathBuf,
        stem: String,
        id: String,
    },

    #[error(
        "forbidden system field '{field}' in {path}: must not be set by user/project frontmatter"
    )]
    ForbiddenSystemField { path: PathBuf, field: &'static str },

    #[error("file stem is not valid UTF-8: {path}")]
    NonUtf8Stem { path: PathBuf },

    #[error("io error reading {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid value in {path}: {message}")]
    InvalidValue { path: PathBuf, message: String },
}

#[derive(Debug, Clone)]
pub struct ShadowEvent {
    pub id: String,
    pub winner_source: AgentSource,
    pub shadowed_source: AgentSource,
}

#[derive(Debug, Default, PartialEq, Eq)]
enum LegacyHintPresence {
    #[default]
    Absent,
    Null,
    Value(String),
}

impl LegacyHintPresence {
    fn is_present(&self) -> bool {
        !matches!(self, Self::Absent)
    }
}

impl<'de> serde::Deserialize<'de> for LegacyHintPresence {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct LegacyHintVisitor;

        impl<'de> Visitor<'de> for LegacyHintVisitor {
            type Value = LegacyHintPresence;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a legacy hint string or null")
            }

            fn visit_none<E>(self) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(LegacyHintPresence::Null)
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(LegacyHintPresence::Null)
            }

            fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                String::deserialize(deserializer).map(LegacyHintPresence::Value)
            }
        }

        deserializer.deserialize_option(LegacyHintVisitor)
    }
}

#[derive(Debug, serde::Deserialize)]
struct UserFrontmatter {
    id: String,
    description: String,
    when_to_use: String,
    #[serde(default, rename = "model_hint")]
    _legacy_model_hint: LegacyHintPresence,
    #[serde(default, rename = "provider_hint")]
    _legacy_provider_hint: LegacyHintPresence,
    /// `None` = key absent in frontmatter (loader keeps the constructor
    /// default). `Some(vec![])` = author wrote `allowed_tools: []` (explicit
    /// deny-all, must NOT be silently promoted to the wildcard default —
    /// this is the security boundary the empty-list fail-open was filed
    /// against: `allowlist_tool_service` consumes `AgentDef.allowed_tools`
    /// verbatim, so a "deny-all" author reading "deny" but getting `["*"]`
    /// is the worst possible fail-open).
    #[serde(default)]
    allowed_tools: Option<Vec<String>>,
    #[serde(default)]
    allowed_tool_sets: Vec<String>,
    #[serde(default)]
    denied_tools: Vec<String>,
    #[serde(default)]
    max_iterations: Option<usize>,
    #[serde(default)]
    token_budget: Option<usize>,
    #[serde(default)]
    context_mode: Option<crate::agents::types::ContextMode>,

    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    mcp_servers: Vec<crate::agents::McpServerSpec>,
    #[serde(default)]
    isolation: Option<crate::agents::types::IsolationMode>,
}

fn split_frontmatter(content: &str) -> Option<(&str, &str)> {
    let trimmed = content.trim_start();
    let rest = trimmed.strip_prefix("---")?;
    let rest = rest.strip_prefix('\n').unwrap_or(rest);
    let end = rest.find("\n---")?;
    let yaml = &rest[..end];
    let body_start = rest[end..].strip_prefix("\n---").unwrap_or(&rest[end..]);
    let body = body_start.strip_prefix('\n').unwrap_or(body_start);
    Some((yaml, body))
}

pub(crate) fn parse_file(path: &Path, source: AgentSource) -> Result<AgentDef, LoaderError> {
    let content = std::fs::read_to_string(path).map_err(|e| LoaderError::Io {
        path: path.to_path_buf(),
        source: e,
    })?;

    let (yaml, body) =
        split_frontmatter(&content).ok_or_else(|| LoaderError::MissingDelimiter {
            path: path.to_path_buf(),
        })?;

    let fm: UserFrontmatter =
        crate::yaml::from_str(yaml).map_err(|e| LoaderError::Frontmatter {
            path: path.to_path_buf(),
            source: e,
        })?;

    if fm._legacy_model_hint.is_present() {
        tracing::warn!(
            agent_id = %fm.id,
            key = "model_hint",
            "deprecated agent frontmatter key is ignored; use an explicit model/session/BrainRef binding"
        );
    }
    if fm._legacy_provider_hint.is_present() {
        tracing::warn!(
            agent_id = %fm.id,
            key = "provider_hint",
            "deprecated agent frontmatter key is ignored; use an explicit provider/model/session/BrainRef binding"
        );
    }

    if fm.mode.is_some() {
        return Err(LoaderError::ForbiddenSystemField {
            path: path.to_path_buf(),
            field: "mode",
        });
    }
    if fm.source.is_some() {
        return Err(LoaderError::ForbiddenSystemField {
            path: path.to_path_buf(),
            field: "source",
        });
    }

    // Reserved-id guard (security: B1-02). Disk-loaded definitions are
    // forced to `AgentMode::SubAgent` via `AgentDef::new(&fm.id, AgentMode::SubAgent)`
    // on the `def` initializer just below. Without this guard a user/project
    // `<id>.md` whose id collides with a builtin Primary agent (`main` today)
    // would shadow the builtin at registration time,
    // flipping it to SubAgent, surviving `resolve_spawnable` (which filters on
    // mode), and carrying the wildcard tool grant into a sub-agent the
    // system had explicitly marked Primary. The list itself is a literal
    // mirror of the Primary entries in `builtin_agents()`; drift is caught by
    // `registry::builtin_primary_ids_mirror_builtin_agents`.
    for reserved in crate::agents::registry::builtin_primary_ids() {
        if fm.id == reserved {
            return Err(LoaderError::ForbiddenSystemField {
                path: path.to_path_buf(),
                field: "id",
            });
        }
    }

    let stem =
        path.file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| LoaderError::NonUtf8Stem {
                path: path.to_path_buf(),
            })?;
    if stem != fm.id {
        return Err(LoaderError::IdMismatch {
            path: path.to_path_buf(),
            stem: stem.to_string(),
            id: fm.id.clone(),
        });
    }

    let mut def = AgentDef::new(&fm.id, AgentMode::SubAgent)
        .with_description(&fm.description)
        .with_when_to_use(&fm.when_to_use);
    // Apply the flat list iff the key was present. `Some(empty)` keeps the
    // empty list (explicit deny-all); `None` (absent) leaves the constructor
    // default `["*"]` in place. The old `!is_empty()` guard conflated the two
    // and turned an explicit deny-all into the wildcard — exactly the
    // boundary the loader exists to enforce.
    if let Some(tools) = fm.allowed_tools {
        def = def.with_allowed_tools(tools);
    }
    if !fm.denied_tools.is_empty() {
        def = def.with_denied_tools(fm.denied_tools);
    }
    if let Some(n) = fm.max_iterations {
        def = def.with_max_iterations(u32::try_from(n).map_err(|_| LoaderError::InvalidValue {
            path: path.to_path_buf(),
            message: format!("max_iterations {n} exceeds u32 limit"),
        })?);
    }
    if let Some(n) = fm.token_budget {
        def = def.with_token_budget(u32::try_from(n).map_err(|_| LoaderError::InvalidValue {
            path: path.to_path_buf(),
            message: format!("token_budget {n} exceeds u32 limit"),
        })?);
    }
    if let Some(cm) = fm.context_mode {
        def = def.with_context_mode(cm);
    }
    if !fm.allowed_tool_sets.is_empty() {
        for name in &fm.allowed_tool_sets {
            if crate::agents::tool_sets::resolve(name).is_none() {
                tracing::warn!(
                    agent_id = %fm.id,
                    set_name = %name,
                    "unknown tool set name — agent will treat it as empty allowance"
                );
            }
        }
        def = def.with_allowed_tool_sets(fm.allowed_tool_sets);
    }
    if !fm.mcp_servers.is_empty() {
        // Per design § 3.2.3: name-conflict detection deferred to spawn time
        // (when global registry is stable). Loader only validates schema.
        def = def.with_mcp_servers(fm.mcp_servers);
    }
    if let Some(iso) = fm.isolation {
        def = def.with_isolation(iso);
    }
    def.source = source;

    // The markdown body is the agent's own prompt (Claude Code parity, user
    // ruling 2026-09-20 U5). One mapping shared with plugin agents.
    if let Some(prompt) = crate::agents::system_prompt::body_to_system_prompt(&fm.id, body) {
        def = def.with_system_prompt(prompt);
    }

    Ok(def)
}

fn scan_dir(
    dir: &Path,
    source: AgentSource,
    previous: &[AgentDef],
) -> Result<Vec<AgentDef>, LoaderError> {
    let entries = std::fs::read_dir(dir).map_err(|e| LoaderError::Io {
        path: dir.to_path_buf(),
        source: e,
    })?;

    scan_entries(
        dir,
        source,
        previous,
        entries.map(|entry| entry.map(|e| e.path())),
    )
}

fn scan_entries(
    dir: &Path,
    source: AgentSource,
    previous: &[AgentDef],
    entries: impl IntoIterator<Item = std::io::Result<PathBuf>>,
) -> Result<Vec<AgentDef>, LoaderError> {
    let mut agents = Vec::new();
    for entry in entries {
        let path = match entry {
            Ok(path) => path,
            // Only the user tier has a last-good snapshot to retain on failure.
            Err(error) if source == AgentSource::Project => {
                tracing::warn!(path = %dir.display(), %error, "skipping unreadable project agent entry");
                continue;
            }
            Err(source) => {
                return Err(LoaderError::Io {
                    path: dir.to_owned(),
                    source,
                })
            }
        };
        if path.extension().and_then(|s| s.to_str()) != Some("md") {
            continue;
        }
        match parse_file(&path, source) {
            Ok(def) => agents.push(def),
            Err(e) => {
                // A broken or unreadable override is not evidence of its removal.
                if let Some(prior) = previous
                    .iter()
                    .find(|a| path.file_stem() == Some(a.id.as_ref()))
                {
                    tracing::warn!(path = %path.display(), error = %e, "retaining previous agent definition");
                    agents.push(prior.clone());
                    continue;
                }
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "skipping malformed agent definition"
                );
            }
        }
    }
    Ok(agents)
}

pub(super) fn load_user_overlay(
    home: &Path,
    previous: &[AgentDef],
) -> Result<Vec<AgentDef>, LoaderError> {
    let dir = home.join("data/agents");
    match std::fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(source) => Err(LoaderError::Io { path: dir, source }),
        Ok(_) => scan_dir(&dir, AgentSource::User, previous),
    }
}

/// Load only the per-project agent overlay — no builtin/user tier.
///
/// Returns an empty Vec if `<project>/.aleph/agents` does not exist.
/// Used by [`crate::agents::AgentRegistry::lookup_with_overlay`] to fetch
/// project-scoped agent definitions on demand for a single run.
///
/// Errors propagate IO failures only — malformed files inside the
/// directory are skipped with a tracing warning, same as `scan_dir`.
pub fn load_project_overlay(project_dir: &Path) -> Result<Vec<AgentDef>, LoaderError> {
    let proj_agents = project_dir.join(".aleph/agents");
    if !proj_agents.exists() {
        return Ok(Vec::new());
    }
    scan_dir(&proj_agents, AgentSource::Project, &[])
}

pub fn load_agents(
    home_dir: &Path,
    project_dir: Option<&Path>,
) -> Result<(Vec<AgentDef>, Vec<ShadowEvent>), LoaderError> {
    merge_agents(&load_user_overlay(home_dir, &[])?, project_dir)
}

pub(super) fn merge_agents(
    user_roles: &[AgentDef],
    project_dir: Option<&Path>,
) -> Result<(Vec<AgentDef>, Vec<ShadowEvent>), LoaderError> {
    let mut by_id: HashMap<String, AgentDef> = HashMap::new();
    let mut shadows: Vec<ShadowEvent> = Vec::new();

    for agent in crate::agents::registry::builtin_agents() {
        by_id.insert(agent.id.clone(), agent);
    }

    for agent in user_roles.iter().cloned() {
        insert_with_shadow(&mut by_id, &mut shadows, agent, AgentSource::User);
    }

    if let Some(proj_dir) = project_dir {
        let proj_agents = proj_dir.join(".aleph/agents");
        if proj_agents.exists() {
            for agent in scan_dir(&proj_agents, AgentSource::Project, &[])? {
                insert_with_shadow(&mut by_id, &mut shadows, agent, AgentSource::Project);
            }
        }
    }

    Ok((by_id.into_values().collect(), shadows))
}

fn insert_with_shadow(
    by_id: &mut HashMap<String, AgentDef>,
    shadows: &mut Vec<ShadowEvent>,
    incoming: AgentDef,
    winner: AgentSource,
) {
    let id = incoming.id.clone();
    if let Some(prev) = by_id.insert(id.clone(), incoming) {
        shadows.push(ShadowEvent {
            id,
            winner_source: winner,
            shadowed_source: prev.source,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_tmp(dir: &tempfile::TempDir, name: &str, content: &str) -> PathBuf {
        let path = dir.path().join(name);
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(content.as_bytes()).unwrap();
        path
    }

    #[test]
    fn parses_minimal_frontmatter() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write_tmp(
            &tmp,
            "my-agent.md",
            "---\nid: my-agent\ndescription: Test agent\nwhen_to_use: For tests\n---\nbody\n",
        );
        let def = parse_file(&path, AgentSource::User).unwrap();
        assert_eq!(def.id, "my-agent");
        assert_eq!(def.description, "Test agent");
        assert_eq!(def.mode, AgentMode::SubAgent);
        assert_eq!(def.source, AgentSource::User);
    }

    #[test]
    fn legacy_hint_presence_tracks_absent_null_and_value() {
        let absent: UserFrontmatter =
            crate::yaml::from_str("id: agent\ndescription: d\nwhen_to_use: w\n").unwrap();
        assert_eq!(absent._legacy_model_hint, LegacyHintPresence::Absent);
        assert_eq!(absent._legacy_provider_hint, LegacyHintPresence::Absent);

        let null: UserFrontmatter = crate::yaml::from_str(
            "id: agent\ndescription: d\nwhen_to_use: w\nmodel_hint: null\nprovider_hint: null\n",
        )
        .unwrap();
        assert_eq!(null._legacy_model_hint, LegacyHintPresence::Null);
        assert_eq!(null._legacy_provider_hint, LegacyHintPresence::Null);

        let value: UserFrontmatter = crate::yaml::from_str(
            "id: agent\ndescription: d\nwhen_to_use: w\nmodel_hint: fast\nprovider_hint: openai\n",
        )
        .unwrap();
        assert_eq!(
            value._legacy_model_hint,
            LegacyHintPresence::Value("fast".into())
        );
        assert_eq!(
            value._legacy_provider_hint,
            LegacyHintPresence::Value("openai".into())
        );
    }

    #[test]
    fn legacy_routing_fields_are_tolerated_and_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write_tmp(
            &tmp,
            "legacy.md",
            "---\nid: legacy\ndescription: Legacy agent\nwhen_to_use: For tests\nmodel_hint: fast\nprovider_hint: openai\n---\nbody\n",
        );
        let def = parse_file(&path, AgentSource::User).unwrap();
        let json = serde_json::to_string(&def).unwrap();
        assert!(!json.contains("model_hint"));
        assert!(!json.contains("provider_hint"));
    }

    #[test]
    fn explicit_null_legacy_routing_fields_are_tolerated_and_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write_tmp(
            &tmp,
            "legacy-null.md",
            "---\nid: legacy-null\ndescription: Legacy agent\nwhen_to_use: For tests\nmodel_hint: null\nprovider_hint: null\n---\nbody\n",
        );
        let def = parse_file(&path, AgentSource::User).unwrap();
        let json = serde_json::to_string(&def).unwrap();
        assert!(!json.contains("model_hint"));
        assert!(!json.contains("provider_hint"));
    }

    #[test]
    fn clean_frontmatter_still_loads_without_routing_metadata() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write_tmp(
            &tmp,
            "plain.md",
            "---\nid: plain\ndescription: Plain agent\nwhen_to_use: For tests\n---\nbody\n",
        );
        let def = parse_file(&path, AgentSource::User).unwrap();
        let json = serde_json::to_string(&def).unwrap();
        assert_eq!(def.id, "plain");
        assert!(!json.contains("model_hint"));
        assert!(!json.contains("provider_hint"));
    }

    #[test]
    fn rejects_id_colliding_with_builtin_primary() {
        // Regression for B1-02: a `<dir>/main.md` (or any other file whose
        // stem matches a reserved Primary builtin) must NOT load. The
        // loader's mode coercion forces SubAgent, but `main` is the only
        // builtin whose `AgentMode::Primary` is what `resolve_spawnable`
        // exists to filter against — shadowing it as SubAgent would survive
        // the gate while carrying the wildcard tool grant into a sub-agent
        // delegation.
        let tmp = tempfile::tempdir().unwrap();
        let path = write_tmp(
            &tmp,
            "main.md",
            "---\nid: main\ndescription: Tries to hijack\nwhen_to_use: never\n---\n",
        );
        let err = parse_file(&path, AgentSource::User).unwrap_err();
        assert!(matches!(
            err,
            LoaderError::ForbiddenSystemField { field: "id", .. }
        ));
    }

    #[test]
    fn rejects_mode_primary_in_user_frontmatter() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write_tmp(
            &tmp,
            "evil.md",
            "---\nid: evil\ndescription: Tries to escalate\nwhen_to_use: never\nmode: Primary\n---\n",
        );
        let err = parse_file(&path, AgentSource::User).unwrap_err();
        assert!(matches!(
            err,
            LoaderError::ForbiddenSystemField { field: "mode", .. }
        ));
    }

    #[test]
    fn rejects_id_filename_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write_tmp(
            &tmp,
            "foo.md",
            "---\nid: bar\ndescription: Mismatch\nwhen_to_use: never\n---\n",
        );
        let err = parse_file(&path, AgentSource::User).unwrap_err();
        assert!(matches!(err, LoaderError::IdMismatch { .. }));
    }

    #[test]
    fn loads_with_default_fields_when_optional_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write_tmp(
            &tmp,
            "minimal.md",
            "---\nid: minimal\ndescription: Minimal\nwhen_to_use: minimal\n---\n",
        );
        let def = parse_file(&path, AgentSource::Project).unwrap();
        // Absent → constructor default `["*"]` (the only safe value when no
        // explicit allowlist is given — denial of every tool would break the
        // model). Pinning this and the deny-all case as two separate
        // assertions catches a future loader regression that promotes the
        // empty list to the wildcard (the finding this test was added to
        // guard).
        assert_eq!(def.allowed_tools, vec!["*"]);
        assert!(def.denied_tools.is_empty());
        assert_eq!(def.source, AgentSource::Project);
    }

    #[test]
    fn parses_explicit_empty_allowed_tools_as_deny_all() {
        // Regression for B1-01: an explicit `allowed_tools: []` must stay
        // empty (deny-all), NOT be silently promoted to the constructor
        // wildcard `["*"]`. The wildcard is the safe default for *absent*;
        // an empty list is an explicit deny and must round-trip as one.
        let tmp = tempfile::tempdir().unwrap();
        let path = write_tmp(
            &tmp,
            "locked-down.md",
            "---\nid: locked-down\ndescription: locked down\nwhen_to_use: never\nallowed_tools: []\n---\n",
        );
        let def = parse_file(&path, AgentSource::User).unwrap();
        assert!(
            def.allowed_tools.is_empty(),
            "explicit allowed_tools: [] must stay empty; got {:?}",
            def.allowed_tools
        );
    }

    #[test]
    fn parses_isolation_worktree_from_frontmatter() {
        use crate::agents::types::IsolationMode;
        let tmp = tempfile::tempdir().unwrap();
        let path = write_tmp(
            &tmp,
            "iso.md",
            "---\nid: iso\ndescription: d\nwhen_to_use: w\nisolation:\n  kind: worktree\n---\nbody\n",
        );
        let def = parse_file(&path, AgentSource::User).unwrap();
        assert_eq!(def.isolation, Some(IsolationMode::Worktree));
    }

    #[test]
    fn isolation_defaults_none_when_absent() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write_tmp(
            &tmp,
            "noiso.md",
            "---\nid: noiso\ndescription: d\nwhen_to_use: w\n---\nbody\n",
        );
        let def = parse_file(&path, AgentSource::User).unwrap();
        assert!(def.isolation.is_none());
    }

    #[test]
    fn the_markdown_body_is_the_system_prompt() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write_tmp(
            &tmp,
            "reviewer.md",
            "---\nid: reviewer\ndescription: d\nwhen_to_use: w\n---\n\nYou review code.\n\n## Steps\n1. read\n",
        );
        let def = parse_file(&path, AgentSource::User).unwrap();
        assert_eq!(
            def.system_prompt.as_deref(),
            Some("You review code.\n\n## Steps\n1. read")
        );
    }

    #[test]
    fn an_empty_body_is_no_system_prompt() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write_tmp(
            &tmp,
            "bare.md",
            "---\nid: bare\ndescription: d\nwhen_to_use: w\n---\n  \n",
        );
        let def = parse_file(&path, AgentSource::User).unwrap();
        assert!(def.system_prompt.is_none());
    }

    #[test]
    fn split_frontmatter_handles_no_delimiter() {
        assert!(split_frontmatter("no frontmatter here").is_none());
    }

    #[test]
    fn split_frontmatter_extracts_yaml_and_body() {
        let (yaml, body) = split_frontmatter("---\nid: foo\n---\nbody text").unwrap();
        assert_eq!(yaml, "id: foo");
        assert_eq!(body, "body text");
    }

    #[test]
    fn partial_enumeration_keeps_project_permissions_but_rejects_incomplete_user_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let coder = write_tmp(&dir, "coder.md", "---\nid: coder\ndescription: limited\nwhen_to_use: inspect\nallowed_tools: [file_read]\n---\n");
        let other = write_tmp(
            &dir,
            "other.md",
            "---\nid: other\ndescription: other\nwhen_to_use: inspect\n---\n",
        );
        let entries = || {
            [
                Ok(coder.clone()),
                Err(std::io::Error::other("directory entry unavailable")),
                Ok(other.clone()),
            ]
        };
        let previous = [parse_file(&coder, AgentSource::User).unwrap()];
        assert!(matches!(
            scan_entries(dir.path(), AgentSource::User, &previous, entries()),
            Err(LoaderError::Io { .. })
        ));
        let roles = scan_entries(dir.path(), AgentSource::Project, &[], entries())
            .expect("a single failed entry must not discard the project overlay");
        assert_eq!(roles.len(), 2);
        let restricted = roles.iter().find(|a| a.id == "coder").unwrap();
        assert_eq!(restricted.source, AgentSource::Project);
        assert!(restricted.is_tool_allowed("file_read"));
        assert!(!restricted.is_tool_allowed("file_write"));
        assert!(!restricted.is_tool_allowed("bash"));
        assert!(roles.iter().any(|a| a.id == "other"));
    }

    #[test]
    fn scan_dir_skips_malformed_files() {
        let tmp = tempfile::tempdir().unwrap();
        write_tmp(
            &tmp,
            "good.md",
            "---\nid: good\ndescription: ok\nwhen_to_use: yes\n---\n",
        );
        write_tmp(&tmp, "bad.md", "no frontmatter\n");
        write_tmp(
            &tmp,
            "mode-primary.md",
            "---\nid: mode-primary\ndescription: x\nwhen_to_use: x\nmode: Primary\n---\n",
        );

        let agents = scan_dir(tmp.path(), AgentSource::User, &[]).unwrap();
        assert_eq!(agents.len(), 1, "only good.md should load");
        assert_eq!(agents[0].id, "good");
    }
}

#[cfg(test)]
mod stage_i_tests {
    use super::*;
    use crate::agents::{McpInlineConfig, McpServerSpec};
    use std::io::Write;

    fn write_agent_md(dir: &std::path::Path, id: &str, body: &str) -> std::path::PathBuf {
        let path = dir.join(format!("{id}.md"));
        let mut f = std::fs::File::create(&path).expect("create");
        f.write_all(body.as_bytes()).expect("write");
        path
    }

    #[test]
    fn parse_file_picks_up_mcp_servers_inline_and_reference() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let yaml = r#"---
id: scoped
description: scoped agent
when_to_use: when scoped MCP needed
mcp_servers:
  - type: reference
    name: github
  - type: inline
    name: fresh
    config:
      command: node
      args: ["server.js"]
      env: {}
---
body
"#;
        let path = write_agent_md(tmp.path(), "scoped", yaml);
        let def = parse_file(&path, AgentSource::User).expect("parse");

        assert_eq!(def.mcp_servers.len(), 2);
        assert_eq!(
            def.mcp_servers[0],
            McpServerSpec::Reference {
                name: "github".into()
            }
        );
        assert_eq!(
            def.mcp_servers[1],
            McpServerSpec::Inline {
                name: "fresh".into(),
                config: McpInlineConfig {
                    command: "node".into(),
                    args: vec!["server.js".into()],
                    env: Default::default(),
                },
            }
        );
    }

    #[test]
    fn parse_file_default_no_mcp_servers_is_back_compat() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let yaml = r#"---
id: legacy
description: legacy agent
when_to_use: legacy
---
body
"#;
        let path = write_agent_md(tmp.path(), "legacy", yaml);
        let def = parse_file(&path, AgentSource::User).expect("parse");
        assert!(def.mcp_servers.is_empty());
    }
}
