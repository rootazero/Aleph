//! `ListSkillsTool` — List available skills (Level 1 metadata).

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tracing::info;

use super::super::{notify_tool_result, notify_tool_start};
use super::list_skill_files;
use crate::error::Result;
use crate::tools::AlephTool;

/// Arguments for `list_skills` tool
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ListSkillsArgs {
    /// Optional: filter by keyword in name or description
    #[serde(default)]
    pub filter: Option<String>,
}

/// Skill summary for listing
#[derive(Debug, Clone, Serialize)]
pub struct SkillSummary {
    /// Skill ID (directory name)
    pub id: String,

    /// Human-readable name
    pub name: String,

    /// Brief description
    pub description: String,

    /// Absolute path to the skill directory.
    ///
    /// Deliberately elided from the listing (`None` → skipped on serialize): a
    /// discovery listing that handed the model the absolute path of *every*
    /// skill up front taught it to `cat <path>/SKILL.md` instead of calling
    /// `skill_read(id)`. The model reads a skill by its `id`; the resolved path
    /// is returned by `skill_read` only when a specific skill is actually read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,

    /// Files available in this skill
    pub files: Vec<String>,

    /// Source location type (project or global)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// Output from `list_skills` tool
#[derive(Debug, Clone, Serialize)]
pub struct ListSkillsOutput {
    /// Whether the operation succeeded
    pub success: bool,

    /// Total number of skills found
    pub count: usize,

    /// List of available skills
    pub skills: Vec<SkillSummary>,
}

/// Skill listing tool
///
/// Lists all available skills with their metadata.
/// Useful for discovering what skills are installed.
///
/// Supports multi-location discovery:
/// - Project level: .aleph/skills/, .claude/skills/
/// - Global level: ~/.aleph/skills, ~/.claude/skills
pub struct ListSkillsTool {
    /// All skills directories (for multi-location discovery)
    skills_dirs: Vec<PathBuf>,
}

impl ListSkillsTool {
    /// Create a new `ListSkillsTool` with a single directory (backwards compatible)
    #[must_use]
    pub fn new(skills_dir: PathBuf) -> Self {
        Self {
            skills_dirs: vec![skills_dir],
        }
    }

    /// Create a `ListSkillsTool` with multiple directories
    #[must_use]
    pub const fn with_directories(skills_dirs: Vec<PathBuf>) -> Self {
        Self { skills_dirs }
    }

    /// Create a `ListSkillsTool` with auto-discovery
    #[must_use]
    pub fn with_auto_discover(project_dir: Option<&Path>) -> Self {
        let skills_dirs = if crate::skill::provider::current().is_some() {
            return Self {
                skills_dirs: Vec::new(),
            };
        } else {
            crate::utils::paths::get_all_skills_dirs(project_dir).unwrap_or_default()
        };

        if skills_dirs.is_empty() {
            // Fallback to default directory
            let default_dir = crate::utils::paths::get_skills_dir()
                .unwrap_or_else(|_| PathBuf::from("~/.aleph/skills"));
            Self {
                skills_dirs: vec![default_dir],
            }
        } else {
            Self { skills_dirs }
        }
    }

    /// Determine source type based on path.
    ///
    /// "global" = installed under `~/.aleph/`, `~/.agents/`, or `~/.claude/`
    /// (skills, extensions, plugins). Everything else is "project"
    /// (workspace-local).
    fn get_source_type(&self, skill_dir: &Path) -> String {
        if let Ok(home) = crate::utils::paths::get_home_dir() {
            let aleph_root = home.join(".aleph");
            let agents_root = home.join(".agents");
            let claude_root = home.join(".claude");
            if skill_dir.starts_with(&aleph_root)
                || skill_dir.starts_with(&agents_root)
                || skill_dir.starts_with(&claude_root)
            {
                return "global".to_string();
            }
        }
        "project".to_string()
    }

    /// Parse skill frontmatter to extract metadata
    fn parse_skill_metadata(&self, skill_md: &Path, selected: bool) -> Option<SkillSummary> {
        let skill_dir = skill_md.parent()?;
        let manifest =
            crate::skill::parse_skill_file(skill_md, crate::skill::guess_source(skill_md)).ok()?;
        let (id, files) = if selected {
            let file = skill_md.file_name()?.to_str()?.to_owned();
            let files = if file == "SKILL.md" {
                list_skill_files(skill_dir)
            } else {
                vec![file]
            };
            (manifest.id().to_string(), files)
        } else {
            (
                skill_dir.file_name()?.to_str()?.to_owned(),
                list_skill_files(skill_dir),
            )
        };
        // Determine source
        let source = self.get_source_type(skill_dir);

        Some(SkillSummary {
            id,
            name: manifest.name().to_string(),
            description: manifest.description().to_string(),
            // Elided from the listing on purpose — see `SkillSummary::location`.
            // The model reads by `id`; the path is only surfaced by `skill_read`.
            location: None,
            files,
            source: Some(source),
        })
    }

    /// Execute the `list_skills` operation (internal implementation)
    async fn call_impl(
        &self,
        args: ListSkillsArgs,
    ) -> std::result::Result<ListSkillsOutput, super::super::error::ToolError> {
        let args_summary = match &args.filter {
            Some(f) => format!("Listing skills (filter: {f})"),
            None => "Listing all skills".to_string(),
        };
        notify_tool_start(Self::NAME, &args_summary);

        let mut skills = Vec::new();
        let mut seen_ids = std::collections::HashSet::new();

        let filter = args.filter.as_ref().map(|filter| filter.to_lowercase());
        if let Some(turn) = crate::skill::provider::current_turn() {
            let catalog = turn
                .explicit_catalog()
                .await
                .map_err(|error| super::super::error::ToolError::Execution(error.to_string()))?;
            for entry in &catalog.entries {
                let metadata = &entry.summary.metadata;
                let id = metadata.id.as_str();
                if !turn.model_can_read(entry).await
                    || filter.as_ref().is_some_and(|filter| {
                        ![id, &metadata.name, &metadata.description]
                            .iter()
                            .any(|value| value.to_lowercase().contains(filter))
                    })
                {
                    continue;
                }
                skills.push(SkillSummary {
                    id: id.to_owned(),
                    name: metadata.name.clone(),
                    description: metadata.description.clone(),
                    location: None,
                    files: Vec::new(),
                    source: Some(metadata.source.provenance()),
                });
            }
        } else if crate::skill::provider::current().is_some() {
            return Err(super::super::error::ToolError::Execution(
                "Skills requires a turn scope".into(),
            ));
        } else {
            for root in &self.skills_dirs {
                #[cfg(test)]
                crate::utils::paths::assert_not_real_claude_home(root, "skill_list");
                let selected = root.is_file();
                for file in crate::utils::paths::skill_manifest_files(root) {
                    let Some(summary) = self.parse_skill_metadata(&file, selected) else {
                        continue;
                    };
                    if filter.as_ref().is_some_and(|filter| {
                        ![&summary.id, &summary.name, &summary.description]
                            .iter()
                            .any(|value| value.to_lowercase().contains(filter))
                    }) {
                        continue;
                    }
                    if seen_ids.insert(summary.id.clone()) {
                        skills.push(summary);
                    }
                }
            }
        }

        // Sort by source (project first), then by ID
        skills.sort_by(|a, b| {
            let a_source = a.source.as_deref().unwrap_or("global");
            let b_source = b.source.as_deref().unwrap_or("global");
            match (a_source, b_source) {
                ("project", "global") => std::cmp::Ordering::Less,
                ("global", "project") => std::cmp::Ordering::Greater,
                _ => a.id.cmp(&b.id),
            }
        });

        let count = skills.len();
        let result_msg = format!("Found {count} skills");
        notify_tool_result(Self::NAME, &result_msg, true);

        info!(count = count, "Listed skills");

        Ok(ListSkillsOutput {
            success: true,
            count,
            skills,
        })
    }
}

impl Default for ListSkillsTool {
    fn default() -> Self {
        Self::with_auto_discover(None)
    }
}

impl Clone for ListSkillsTool {
    fn clone(&self) -> Self {
        Self {
            skills_dirs: self.skills_dirs.clone(),
        }
    }
}

/// Implementation of `AlephTool` trait for `ListSkillsTool`
#[async_trait]
impl AlephTool for ListSkillsTool {
    const NAME: &'static str = "skill_list";
    const DESCRIPTION: &'static str = r#"List all available skills installed on the system.

Use this tool to discover what skills are available before using skill.read.
Each skill has an ID, name, and description. Read a skill by its ID with
skill.read(skill_id) — the id is the handle, do not cat SKILL.md.

Skills are discovered from multiple locations:
- Project level: .aleph/skills/, .claude/skills/ (traverse up to git root)
- Global level: ~/.aleph/skills, ~/.claude/skills

After finding a relevant skill, use skill.read(skill_id) to load its full instructions."#;

    type Args = ListSkillsArgs;
    type Output = ListSkillsOutput;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        self.call_impl(args).await.map_err(Into::into)
    }
}
