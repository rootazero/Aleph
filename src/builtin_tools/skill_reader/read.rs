//! `ReadSkillTool` — Read skill instructions (Level 2) or resources (Level 3).

use std::fs;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use super::super::error::ToolError;
use super::super::{notify_tool_result, notify_tool_start};
use super::list_skill_files;
use crate::error::Result;
use crate::extension::hooks::ShellHookConsent;
use crate::sync_primitives::Arc;
use crate::tools::AlephTool;

/// Arguments for `read_skill` tool
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ReadSkillArgs {
    /// The skill identifier (directory name, e.g., "refine-text", "translate")
    pub skill_id: String,

    /// Optional: specific file to read within the skill directory.
    /// Defaults to "SKILL.md" if not specified.
    /// Use this to access Level 3 resources like "ADVANCED.md", "REFERENCE.md", etc.
    #[serde(default)]
    pub file_name: Option<String>,
}

/// Output from `read_skill` tool
#[derive(Debug, Clone, Serialize)]
pub struct ReadSkillOutput {
    /// Whether the operation succeeded
    pub success: bool,

    /// The skill ID that was read
    pub skill_id: String,

    /// The file that was read
    pub file_name: String,

    /// The content of the skill file (instructions or resources)
    pub content: String,

    /// Size of the file in bytes
    pub size: u64,

    /// Absolute path to the skill directory. Provided so the agent can run
    /// bundled scripts referenced by the instructions (the same dir the body's
    /// `${ALEPH_SKILL_DIR}` token expands to). To *read* a supporting file, use
    /// `skill_read` with `file_name` — see `usage_hint` — not `cat` on this path.
    pub location: String,

    /// List of other files available in this skill directory
    /// Useful for discovering Level 3 resources
    pub available_files: Vec<String>,

    /// How to read the files listed in `available_files`: call
    /// `skill_read(skill_id, file_name=…)` rather than `cat`-ing them off
    /// `location`. Empty when the skill ships no supporting files.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub usage_hint: String,

    /// Where these instructions came from: `bundled` (shipped with Aleph),
    /// `user` (present in the global skills directory), `workspace` (came with
    /// this project's checkout), or `plugin:<id>`.
    ///
    /// See [`SkillSource::provenance`](crate::domain::skill::SkillSource::provenance)
    /// for why this is here and why it is stated rather than acted on. Carried
    /// on the read rather than on the always-on `<available_skills>` index:
    /// the index costs bytes on every request for ~90 entries, and the moment
    /// the answer matters is the moment the body is about to be followed.
    pub provenance: String,
}

/// Skill reading tool
///
/// Allows the agent to actively read skill instructions and resources.
/// This implements Claude's Progressive Disclosure pattern where:
/// - The agent sees skill metadata in the system prompt
/// - The agent calls this tool to load full instructions when needed
/// - The agent can request additional resources as needed
///
/// Supports multi-location discovery:
/// - Project level: .aleph/skills/, .claude/skills/
/// - Global level: ~/.aleph/skills, ~/.claude/skills
pub struct ReadSkillTool {
    /// All skills directories (for multi-location discovery)
    skills_dirs: Vec<PathBuf>,

    /// Maximum file size to read (5MB default)
    max_file_size: u64,

    /// The consent registry a skill's inline commands answer to; `None`: the
    /// process-wide one (`ShellHookConsent::shared`), resolved at use.
    consent: Option<Arc<ShellHookConsent>>,
}

impl ReadSkillTool {
    /// Create a new `ReadSkillTool` with a single directory (backwards compatible)
    #[must_use]
    pub fn new(skills_dir: PathBuf) -> Self {
        Self {
            skills_dirs: vec![skills_dir],
            max_file_size: 5 * 1024 * 1024, // 5MB
            consent: None,
        }
    }

    /// Create a `ReadSkillTool` with multiple directories
    #[must_use]
    pub const fn with_directories(skills_dirs: Vec<PathBuf>) -> Self {
        Self {
            skills_dirs,
            max_file_size: 5 * 1024 * 1024,
            consent: None,
        }
    }

    /// Create a `ReadSkillTool` with auto-discovery
    #[must_use]
    pub fn with_auto_discover(project_dir: Option<&Path>) -> Self {
        if crate::skill::provider::current().is_some() {
            return Self::with_directories(Vec::new());
        }
        let skills_dirs = crate::utils::paths::get_all_skills_dirs(project_dir).unwrap_or_default();

        if skills_dirs.is_empty() {
            // Fallback to default directory
            let default_dir = crate::utils::paths::get_skills_dir()
                .unwrap_or_else(|_| PathBuf::from("~/.aleph/skills"));
            Self {
                skills_dirs: vec![default_dir],
                max_file_size: 5 * 1024 * 1024,
                consent: None,
            }
        } else {
            Self {
                skills_dirs,
                max_file_size: 5 * 1024 * 1024,
                consent: None,
            }
        }
    }

    /// Create with custom max file size
    #[must_use]
    pub const fn with_max_size(mut self, max_size: u64) -> Self {
        self.max_file_size = max_size;
        self
    }

    /// Check a skill's inline commands against `consent` instead of the
    /// process-wide registry (a test's own file).
    #[cfg(all(test, unix))]
    #[must_use]
    pub(crate) fn with_consent(mut self, consent: Arc<ShellHookConsent>) -> Self {
        self.consent = Some(consent);
        self
    }

    /// The roots [`Self::scan_skill_dirs`] would scan for `skill_id`,
    /// resolved on the caller's thread — they depend on the agent-id
    /// task-local, which does not cross into `spawn_blocking`.
    pub(crate) fn skill_dirs(project_dir: Option<&Path>) -> Vec<PathBuf> {
        Self::with_auto_discover(project_dir).skills_dirs
    }

    /// Where `skill_read` would load `skill_id` from, in a run whose
    /// project is `project_dir` (and whose agent id task-local is in
    /// scope): every candidate directory, the one it reads first. Named so
    /// the `/<skill>` pre-grant (`gateway::execution_engine::
    /// slash_skill_pregrant`) judges the body the model will actually
    /// follow, by this resolution rather than a second one.
    ///
    /// Split in two (`skill_dirs` + `scan_skill_dirs`) so the scan can run
    /// on a blocking thread: the roots depend on the agent-id task-local,
    /// which does not cross into `spawn_blocking`.
    pub(crate) fn scan_skill_files(skills_dirs: Vec<PathBuf>, skill_id: &str) -> Vec<PathBuf> {
        let mut hits = Vec::new();
        let mut seen_canonical = std::collections::HashSet::new();
        for skills_dir in &skills_dirs {
            #[cfg(test)]
            crate::utils::paths::assert_not_real_claude_home(skills_dir, "skill_read");
            if skills_dir.is_file() {
                let source = crate::skill::guess_source(skills_dir);
                if crate::skill::parse_skill_file(skills_dir, source)
                    .is_ok_and(|manifest| manifest.id().as_str() == skill_id)
                    && seen_canonical.insert(skills_dir.clone())
                {
                    hits.push(skills_dir.clone());
                }
                continue;
            }
            // First: the obvious match — directory whose name equals the id.
            let skill_dir = skills_dir.join(skill_id);
            let skill_file = skill_dir.join("SKILL.md");
            if skill_dir.is_dir() && skill_file.exists() {
                let key = fs::canonicalize(&skill_file).unwrap_or_else(|_| skill_file.clone());
                if seen_canonical.insert(key) {
                    hits.push(skill_file);
                }
            }
            // Fallback: scan sibling dirs whose SKILL.md frontmatter slugs to
            // the requested id (manifest `name` may differ from the on-disk
            // dir, e.g. hub installs). Without this the id the registry /
            // prompt advertises cannot be resolved by `skill_read`.
            if let Ok(entries) = std::fs::read_dir(skills_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !path.is_dir() || !path.join("SKILL.md").exists() {
                        continue;
                    }
                    let file = path.join("SKILL.md");
                    if slug_from_skill_md(&path).as_deref() == Some(skill_id)
                        && seen_canonical
                            .insert(fs::canonicalize(&file).unwrap_or_else(|_| file.clone()))
                    {
                        hits.push(file);
                    }
                }
            }
        }
        hits
    }

    /// Collect every *distinct* directory that contains skill `skill_id`
    /// (a `SKILL.md`), in precedence order (agent > project > global, per
    /// [`crate::utils::paths::get_all_skills_dirs`]).
    ///
    /// Paths are canonicalized so symlink / hard-link twins that resolve to the
    /// same physical directory collapse to a single hit: a skill installed once
    /// but surfaced through several roots (e.g. `~/.aleph/skills/<id>` and
    /// `~/.claude/skills/<id>` both symlinking `~/.agents/skills/<id>`) is NOT a
    /// collision. Canonicalization failures fall back to the raw path so a real
    /// hit is never dropped. Genuine collisions (distinct physical dirs sharing
    /// an id) are preserved for the caller to resolve by precedence — mirroring
    /// codex's `seen_canonical_keys` dedup and `skill_list`'s first-occurrence
    /// win rather than hermes-agent's hard refusal.
    fn find_skill_files(&self, skill_id: &str) -> Vec<PathBuf> {
        Self::scan_skill_files(self.skills_dirs.clone(), skill_id)
    }

    /// Validate `skill_id` to prevent path traversal attacks
    fn validate_skill_id(&self, skill_id: &str) -> std::result::Result<(), ToolError> {
        // Check for empty
        if skill_id.is_empty() {
            return Err(ToolError::InvalidArgs(
                "skill_id cannot be empty".to_string(),
            ));
        }

        // Check for path traversal attempts
        if skill_id.contains("..") || skill_id.contains('/') || skill_id.contains('\\') {
            return Err(ToolError::InvalidArgs(
                "skill_id cannot contain path separators or '..'".to_string(),
            ));
        }

        // Check for hidden files
        if skill_id.starts_with('.') {
            return Err(ToolError::InvalidArgs(
                "skill_id cannot start with '.'".to_string(),
            ));
        }

        Ok(())
    }

    /// Validate a `file_name` that MAY contain forward-slash subdir segments
    /// (e.g. `references/guide.md`). Rejects `..` components, absolute paths,
    /// backslashes, and any leading-dot segment. The caller additionally
    /// confirms the resolved path stays inside the skill dir via `is_path_within`.
    fn validate_file_name(&self, file_name: &str) -> std::result::Result<(), ToolError> {
        if file_name.is_empty() {
            return Err(ToolError::InvalidArgs("file_name cannot be empty".into()));
        }
        if file_name.contains('\\') {
            return Err(ToolError::InvalidArgs(
                "file_name cannot contain backslashes".into(),
            ));
        }
        let path = std::path::Path::new(file_name);
        if path.is_absolute() {
            return Err(ToolError::InvalidArgs(
                "file_name cannot be absolute".into(),
            ));
        }
        for component in path.components() {
            match component {
                std::path::Component::ParentDir => {
                    return Err(ToolError::InvalidArgs(
                        "invalid file_name: traversal via '..' is not allowed".into(),
                    ));
                }
                std::path::Component::Normal(seg) => {
                    if seg.to_string_lossy().starts_with('.') {
                        return Err(ToolError::InvalidArgs(
                            "file_name segments cannot start with '.'".into(),
                        ));
                    }
                }
                _ => {
                    return Err(ToolError::InvalidArgs(
                        "file_name contains an invalid path component".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Execute the `read_skill` operation (internal implementation)
    async fn call_impl(
        &self,
        args: ReadSkillArgs,
    ) -> std::result::Result<ReadSkillOutput, ToolError> {
        let args_summary = format!(
            "Reading skill: {} (file: {})",
            args.skill_id,
            args.file_name.as_deref().unwrap_or("SKILL.md")
        );
        notify_tool_start(Self::NAME, &args_summary);

        // Validate skill_id
        self.validate_skill_id(&args.skill_id)?;

        // Determine file to read
        let file_name = args.file_name.as_deref().unwrap_or("SKILL.md");
        self.validate_file_name(file_name)?;

        if let Some(turn) = crate::skill::provider::current_turn() {
            return self
                .read_from_provider(&turn, &args.skill_id, file_name)
                .await;
        }
        if crate::skill::provider::current().is_some() {
            return Err(ToolError::Execution("Skills requires a turn scope".into()));
        }

        // Resolve `skill_id` to a directory across all configured locations.
        // `find_skill_dirs` already folded symlink twins, so any remaining
        // multi-hit is a genuine same-name collision across distinct physical
        // dirs. Resolve it by precedence — the highest-priority root wins
        // (agent > project > global) — matching `skill_list`'s first-occurrence
        // dedup and Claude Code's "closer skill wins". A hard refusal here only
        // stranded the caller: the skill index the model is shown already
        // surfaces exactly one entry per id, so refusing to read what it was
        // shown is an internal contradiction (it fell back to a raw `cat` loop).
        // Shadowed dirs are logged so genuine collisions stay observable.
        let mut candidates = self.find_skill_files(&args.skill_id).into_iter();
        let Some(skill_manifest) = candidates.next() else {
            let error_msg = format!("Skill '{}' not found", args.skill_id);
            notify_tool_result(Self::NAME, &error_msg, false);
            return Err(ToolError::NotFound(error_msg));
        };
        let shadowed: Vec<String> = candidates.map(|p| p.display().to_string()).collect();
        if !shadowed.is_empty() {
            warn!(
                skill_id = %args.skill_id,
                winner = %skill_manifest.display(),
                shadowed = ?shadowed,
                "skill id resolves to multiple distinct locations; using highest-precedence match"
            );
        }

        let skill_dir = skill_manifest
            .parent()
            .ok_or_else(|| ToolError::InvalidArgs("Skill manifest has no parent directory".into()))?
            .to_path_buf();
        let file_path = if file_name == "SKILL.md"
            || skill_manifest
                .file_name()
                .is_some_and(|name| name == file_name)
        {
            skill_manifest.clone()
        } else if skill_manifest
            .file_name()
            .is_some_and(|name| name == "SKILL.md")
        {
            skill_dir.join(file_name)
        } else {
            return Err(ToolError::NotFound(format!(
                "File '{file_name}' is not part of this skill"
            )));
        };

        // Defense in depth: ensure the resolved path stays inside skill_dir.
        if !crate::utils::path_within::is_path_within(&skill_dir, &file_path) {
            return Err(ToolError::InvalidArgs(
                "file_name escapes the skill directory".into(),
            ));
        }

        // Check file exists
        if !file_path.exists() || !file_path.is_file() {
            let available = list_skill_files(&skill_dir);
            let error_msg = format!(
                "File '{}' not found in skill '{}'. Available files: {:?}",
                file_name, args.skill_id, available
            );
            notify_tool_result(Self::NAME, &error_msg, false);
            return Err(ToolError::NotFound(error_msg));
        }

        // Symlink-safe containment: the lexical check above does not resolve
        // symlinks, so a `Normal`-component path that traverses a symlink could
        // still escape the skill dir. Canonicalize both and re-check. Both the
        // skill dir and the resolved target share the same real root, so the
        // supported symlinked-skill-dir twins keep working while a symlink that
        // points outside the skill is rejected. Fail closed if either path
        // cannot be resolved (the file already passed exists()/is_file()).
        let real_base = fs::canonicalize(&skill_dir)
            .map_err(|e| ToolError::Execution(format!("Failed to resolve skill dir: {e}")))?;
        let real_target = fs::canonicalize(&file_path)
            .map_err(|e| ToolError::Execution(format!("Failed to resolve file path: {e}")))?;
        if !real_target.starts_with(&real_base) {
            return Err(ToolError::InvalidArgs(
                "file_name escapes the skill directory".into(),
            ));
        }

        // Check file size
        let metadata = fs::metadata(&file_path)
            .map_err(|e| ToolError::Execution(format!("Failed to read file metadata: {e}")))?;

        if metadata.len() > self.max_file_size {
            let error_msg = format!(
                "File too large: {} bytes (max: {} bytes)",
                metadata.len(),
                self.max_file_size
            );
            notify_tool_result(Self::NAME, &error_msg, false);
            return Err(ToolError::Execution(error_msg));
        }

        // Read file content
        let raw_content = fs::read_to_string(&file_path)
            .map_err(|e| ToolError::Execution(format!("Failed to read file: {e}")))?;

        let available_files = list_skill_files(&skill_dir);
        let provenance = crate::skill::guess_source(&skill_dir).provenance();
        self.finish_read(
            &args.skill_id,
            file_name,
            &skill_manifest,
            raw_content,
            available_files,
            file_path == skill_manifest,
            provenance,
            None,
        )
        .await
    }

    async fn read_from_provider(
        &self,
        turn: &crate::skill::provider::SkillTurn,
        id: &str,
        file_name: &str,
    ) -> std::result::Result<ReadSkillOutput, ToolError> {
        let catalog = turn.explicit_catalog().await.map_err(provider_error)?;
        let entry = catalog
            .entries
            .iter()
            .find(|entry| entry.summary.metadata.id.as_str() == id)
            .ok_or_else(|| ToolError::NotFound(format!("Skill '{id}' not found")))?;
        if !turn.can_read(entry).await {
            return Err(ToolError::NotFound(format!("Skill '{id}' not found")));
        }
        let manifest = turn
            .context
            .manifest_path(entry)
            .ok_or_else(|| ToolError::NotFound(format!("Skill '{id}' has no current manifest")))?;
        let document = turn
            .provider
            .read(&turn.context, entry)
            .await
            .map_err(provider_error)?;
        let primary =
            file_name == "SKILL.md" || manifest.file_name().is_some_and(|name| name == file_name);
        let available_files: Vec<_> = document
            .resources
            .iter()
            .filter_map(|path| path.as_path().to_str().map(|name| name.replace('\\', "/")))
            .collect();
        let content = if primary {
            document.source_text
        } else {
            if !available_files.iter().any(|name| name == file_name) {
                return Err(ToolError::NotFound(format!(
                    "File '{file_name}' not found in skill '{id}'"
                )));
            }
            turn.provider
                .read_resource(&turn.context, entry, PathBuf::from(file_name).into())
                .await
                .map_err(provider_error)?
        };
        self.finish_read(
            id,
            file_name,
            &manifest,
            content,
            available_files,
            primary,
            entry.summary.metadata.source.provenance(),
            crate::skill::management::SkillCredential::for_entry(entry),
        )
        .await
    }

    async fn finish_read(
        &self,
        id: &str,
        file_name: &str,
        skill_manifest: &Path,
        raw_content: String,
        available_files: Vec<String>,
        primary: bool,
        provenance: String,
        credential: Option<crate::skill::management::SkillCredential>,
    ) -> std::result::Result<ReadSkillOutput, ToolError> {
        let size = raw_content.len() as u64;
        if size > self.max_file_size {
            return Err(ToolError::Execution(format!(
                "File too large: {size} bytes (max: {} bytes)",
                self.max_file_size
            )));
        }
        let skill_dir = skill_manifest.parent().ok_or_else(|| {
            ToolError::InvalidArgs("Skill manifest has no parent directory".into())
        })?;
        // Preprocess Markdown instruction files: expand `${ALEPH_SKILL_DIR}`
        // in the prose and, when the skill opts in via `allow-inline-shell:
        // true`, splice in the output of its inline commands — each one only
        // on an operator's call whose tool gate would not deny `bash`, and
        // only once approved (`aleph-server hooks test`), else a placeholder
        // naming why (`skill::preprocess` has the rules). The expanded body
        // is re-scanned by the content guard post-splice, so a snippet whose
        // stdout trips the guard fails the read rather than reaching the
        // model unexamined. Non-Markdown resources (scripts, data) are
        // returned verbatim so their bytes are never altered. Content with no
        // template token and no opt-in is returned unchanged — existing
        // skills render identically.
        let content = if file_name.to_ascii_lowercase().ends_with(".md") {
            let consent = self
                .consent
                .clone()
                .unwrap_or_else(ShellHookConsent::shared);
            let ctx = crate::skill::SkillPreprocessContext::for_manifest_read_with_credential(
                skill_manifest,
                skill_dir.to_path_buf(),
                consent,
                credential,
            );
            crate::skill::preprocess_skill_content(&raw_content, &ctx)
                .await
                .map_err(|e| ToolError::Execution(format!("skill preprocessing refused: {e}")))?
        } else {
            raw_content
        };

        // Steer the model to read supporting files through the skill mechanism
        // rather than `cat`-ing them off the absolute `location` path. Only
        // meaningful when the skill ships supporting files (`available_files`
        // already excludes the primary SKILL.md).
        let usage_hint = if available_files.is_empty() {
            String::new()
        } else {
            format!(
                "To read a supporting file in this skill, call \
                 skill_read(skill_id=\"{}\", file_name=\"<one of available_files>\"). \
                 Do not cat files from `location`.",
                id
            )
        };

        let result_msg = format!("Read {size} bytes from {id}/{file_name}");
        notify_tool_result(Self::NAME, &result_msg, true);
        info!(skill_id = %id, file_name = %file_name, size, "Skill file read successfully");

        if let Some(parent) = crate::skill::usage::sidecar_dir_for_manifest(skill_manifest) {
            if primary {
                crate::skill::record_use_in_dir(parent, id);
            } else {
                crate::skill::UsageStore::new(parent).record_view(id);
            }
        }

        Ok(ReadSkillOutput {
            success: true,
            skill_id: id.to_owned(),
            file_name: file_name.to_owned(),
            content,
            size,
            location: skill_dir.to_string_lossy().to_string(),
            available_files,
            usage_hint,
            provenance,
        })
    }
}

fn provider_error(error: crate::skill::provider::SkillProviderError) -> ToolError {
    ToolError::Execution(error.to_string())
}

impl Default for ReadSkillTool {
    fn default() -> Self {
        Self::with_auto_discover(None)
    }
}

impl Clone for ReadSkillTool {
    fn clone(&self) -> Self {
        Self {
            skills_dirs: self.skills_dirs.clone(),
            max_file_size: self.max_file_size,
            consent: self.consent.clone(),
        }
    }
}

/// Read the first `name:` frontmatter line from `<skill_dir>/SKILL.md`
/// and return the same slug the registry uses (lowercase, spaces → `-`).
/// Returns `None` for any I/O / parse failure so the caller can simply
/// skip that directory instead of erroring out of the whole lookup.
fn slug_from_skill_md(skill_dir: &std::path::Path) -> Option<String> {
    let body = std::fs::read_to_string(skill_dir.join("SKILL.md")).ok()?;
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("name:") {
            let name = rest.trim().trim_matches(['"', '\'']).trim();
            if name.is_empty() {
                return None;
            }
            return Some(name.to_lowercase().replace(' ', "-"));
        }
    }
    None
}

/// Implementation of `AlephTool` trait for `ReadSkillTool`
#[async_trait]
impl AlephTool for ReadSkillTool {
    const NAME: &'static str = "skill_read";
    const DESCRIPTION: &'static str = r#"Read the instructions of an installed skill.

Use this tool when you need to execute a task that matches a skill's purpose.
The skill instructions tell you exactly how to approach the task.

After reading a skill, you MUST follow its instructions exactly.
Skill instructions are task directives, not suggestions.

Skills are discovered from multiple locations:
- Project level: .aleph/skills/, .claude/skills/ (traverse up to git root)
- Global level: ~/.aleph/skills, ~/.claude/skills

Examples:
- User asks to "refine this text" → skill.read(skill_id="refine-text")
- User asks to "translate to Chinese" → skill.read(skill_id="translate")
- User asks to "summarize this" → skill.read(skill_id="summarize")

To read a skill's bundled resources (REFERENCE.md, CHECKLIST.md, or any entry in
the returned `available_files`), you MUST call this tool again with file_name —
do NOT `cat` or `file_read` them by absolute path:
- skill.read(skill_id="code-review", file_name="CHECKLIST.md")
Reading a resource by its absolute `location` path skips the preprocessing below
and yields stale content; use `location` ONLY to execute bundled scripts.

Markdown instructions are preprocessed on read: `${ALEPH_SKILL_DIR}` expands to
the skill's directory (use it to reference bundled scripts/resources). Skills
that declare `allow-inline-shell: true` in their frontmatter may also embed
live context via inline-shell snippets written as !`command`."#;

    type Args = ReadSkillArgs;
    type Output = ReadSkillOutput;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        self.call_impl(args).await.map_err(Into::into)
    }
}
