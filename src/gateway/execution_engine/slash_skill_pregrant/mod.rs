//! `/name` → which registration it names, and what its `allowed-tools:`
//! does to this turn: a plugin COMMAND's RESTRICTS the tool surface, a
//! SKILL's PRE-GRANTS the listed tools (they run without the tier's
//! confirmation; the surface is untouched — Claude Code's reading, which
//! gives the one frontmatter key both meanings).
//!
//! A pre-grant is an approval bypass, so [`split`] grants one only when all
//! of these hold, and answers "no pre-grant" to everything else:
//!
//! 1. **The registration is a skill.** A plugin command and a skill both
//!    reach `execute.rs` as a `type: "skill"` slash mode, and the mode does
//!    not say which. The skill is the `SkillSystem`'s manifest at the mode's
//!    `skill_id` whose source agrees with the mode's owner — the manifest the
//!    catalog row was built from (`SkillInfo::from(&SkillManifest)`). A
//!    command never has one (manifest ids never contain the `:` of a
//!    command's qualified id), whether or not it would be admitted, so a
//!    command that fails admission keeps its RESTRICTION and never turns it
//!    into a pre-grant. Anything unresolvable restricts, as every
//!    `type: "skill"` mode did before.
//! 2. **A person typed it, as an operator, with somebody there.**
//!    - The slash mode carries the typed marker
//!      (`slash_skill_scope::is_typed`): a human-facing surface — the
//!      `chat.send` / `agent.run` handlers or the inbound router — stamped
//!      it. A `/skill` whose text came from `sessions_send`, a team task,
//!      cron, heartbeat, A2A or the OpenAI shim is stamped by `execute()`'s
//!      safety net, without the marker: no pre-grant. The same holds for the
//!      model reading a skill itself (`skill_read`), which has no mode at
//!      all.
//!    - The run is not unattended (`UNATTENDED_KEY`).
//!    - The caller is an operator (`role_is_operator`, the predicate a plugin
//!      command's inline shell is gated on). A guest's or member's `/skill`
//!      still runs, on the whole surface — its `Ask` is the operator's
//!      approval, and a skill's text does not get to remove it.
//! 3. **Everything the model can load under this id is operator-owned.** The
//!    body reaches the model only through `skill_read`, which resolves the id
//!    by its own precedence (agent > project > user > plugin), not the
//!    `SkillSystem` registry's — so the candidates judged are
//!    `skill_read`'s own, for this run's project and agent
//!    (`ReadSkillTool::skill_dirs` + `scan_skill_files`). Each must sit in a user-level root
//!    (`utils::paths::user_skills_roots`) or an active plugin's published
//!    skills dir whose key is `ScopeKey::Global` — and must be denied to the model's file tools
//!    (`file_ops::get_denied_paths`, which denies every
//!    `utils::paths::pregrant_roots` entry), or the model could add a name
//!    to the file that registration validates at the next boot. A project's
//!    `.aleph/skills` / `.claude/skills`, a project-scoped plugin and an
//!    agent-level dir do not pre-grant: Aleph has no workspace-trust dialog,
//!    and a cloned repository must not lift approval for `bash` on the first
//!    `/skill`. Judging only the registry's winner would not do: a project
//!    `foo` shadows a user-level `foo` for `skill_read` while the registry
//!    can still answer with the user's.
//! 4. **The list is the loaded file's own declaration** — the body the model
//!    will follow — **bounded by the list registration validated at the last
//!    boot**, which the mode carries (known tool names only, no globs, nothing
//!    added to the file since that boot — skill rows register only at
//!    startup, so an addition that survives a restart IS the registered list;
//!    3's denylist is what keeps the model from making one). Never a key the
//!    request arrived with: `execute()` removes that first
//!    (`slash_skill_scope::forget_at_ingress`).
//!
//! The pre-grant is folded into the turn's policy by
//! `turn_permissions::apply_pregrant`. It lifts the tier's NAME-level `Ask`
//! and nothing else: explicit entries, a non-`allow` default, the `Plan`
//! floor, a tool's own `requires_confirmation`, the gate-removal floor and
//! the argument-level cards (the folded entries carry their provenance,
//! `TurnToolPolicy`) all stay in force.

use serde_json::Value;
use tracing::info;

use crate::builtin_tools::skill_reader::ReadSkillTool;
use crate::domain::skill::{SkillId, SkillSource};
use crate::extension::visibility::ScopeKey;
use crate::gateway::inbound_router::SLASH_COMMAND_MODE_KEY;
use crate::skill::SkillSystem;

use super::{slash_skill_scope, RunRequest};

#[cfg(test)]
mod tests;

/// Derive this turn's tool facts from its slash mode: a command's
/// restriction, or a skill's pre-grant. `execute.rs` calls this once, for
/// every request, before the fast path; it is the only writer of either key.
pub(super) async fn split(request: &mut RunRequest, agent_id: &str) {
    if let Some(provider) = crate::skill::provider::current() {
        let Some(mode) = skill_mode(&request.metadata) else {
            return;
        };
        if mode.get("provider_selection").is_some() {
            admit_provider_skill(request, agent_id, &mode, &provider).await;
        } else if mode
            .get("skill_id")
            .and_then(Value::as_str)
            .is_some_and(|id| id.contains(':'))
        {
            slash_skill_scope::stamp_from_mode(&mut request.metadata, &mode);
        }
        return;
    }
    split_with(request, agent_id, crate::skill::shared_skill_system()).await;
}

async fn admit_provider_skill(
    request: &mut RunRequest,
    agent_id: &str,
    mode: &Value,
    provider: &crate::skill::provider::SkillsProvider,
) {
    use crate::skill::provider::SkillAccess;

    let admitted = async {
        if !slash_skill_scope::is_typed(&request.metadata)
            || !request.session_key.is_interactive()
            || super::is_unattended(&request.metadata)
        {
            return None;
        }
        let id = mode.get("skill_id")?.as_str()?;
        let selection = mode.get("provider_selection")?;
        let context = request_skill_context(request, agent_id).await;
        let catalog = provider
            .catalog(&context, SkillAccess::Explicit)
            .await
            .ok()?;
        let entry = catalog.entries.iter().find(|entry| {
            let summary = &entry.summary;
            summary.metadata.id.as_str() == id
                && summary.metadata.is_user_invocable()
                && selection.get("generation").and_then(Value::as_u64)
                    == Some(entry.provider_generation())
                && selection.get("root").and_then(Value::as_str) == Some(&summary.ticket.root_id)
                && selection.get("digest").and_then(Value::as_str)
                    == Some(&hex::encode(summary.ticket.digest))
        })?;
        if !crate::skill::provider::is_enabled(&entry.summary.metadata).await {
            return None;
        }
        let document = provider.read(&context, entry).await.ok()?;
        let declared = document
            .manifest
            .allowed_tools()
            .unwrap_or_default()
            .to_vec();
        let mut registered = Vec::new();
        if entry.summary.unique_source
            && crate::tools::turn_context::role_is_operator(
                request.metadata.get("caller_role").map(String::as_str),
            )
            && provider_skill_dir_is_operator_owned(&context, &entry.summary.ticket).await
        {
            registered.extend(
                declared
                    .iter()
                    .filter_map(|name| crate::skill::frontmatter::pregrant_tool_name(name))
                    .filter(|name| crate::executor::is_builtin_tool_name(name)),
            );
        }
        if let Some(path) = context.manifest_path(entry) {
            let id = id.to_owned();
            if let Err(error) = tokio::task::spawn_blocking(move || {
                if let Some(dir) = crate::skill::usage::sidecar_dir_for_manifest(&path) {
                    crate::skill::record_use_in_dir(dir, &id);
                }
            })
            .await
            {
                tracing::warn!(%error, "Could not record slash Skill use");
            }
        }
        Some((
            declared,
            registered,
            entry.lease.owner_generation.0,
            entry.summary.ticket.key.input_revision,
        ))
    }
    .await;
    let mut mode = mode.clone();
    mode["provider_admitted"] = Value::Bool(admitted.is_some());
    if let Some((declared, registered, owner_generation, input_revision)) = admitted {
        mode["provider_owner_generation"] = Value::from(owner_generation);
        mode["provider_input_revision"] = Value::from(input_revision);
        slash_skill_scope::stamp_pregrant_from_names(&mut request.metadata, &declared, &registered);
    }
    request
        .metadata
        .insert(SLASH_COMMAND_MODE_KEY.to_owned(), mode.to_string());
}

pub(super) fn permits_legacy_pregrant(request: &RunRequest) -> bool {
    crate::skill::provider::current().is_none()
        && skill_mode(&request.metadata)
            .is_some_and(|mode| mode.get("provider_selection").is_none())
}

pub(super) async fn validate_provider_pregrant(
    request: &RunRequest,
    agent_id: &str,
) -> Option<std::sync::Arc<crate::skill::provider::SkillPregrant>> {
    use crate::skill::provider::{admitted_entry, SkillPregrant};

    let provider = crate::skill::provider::current()?;
    let context = request_skill_context(request, agent_id).await;
    let entry = admitted_entry(&request.metadata, &provider, &context).await?;
    if !entry.summary.unique_source
        || !provider_skill_dir_is_operator_owned(&context, &entry.summary.ticket).await
    {
        return None;
    }
    let grant = SkillPregrant {
        provider,
        context,
        entry,
    };
    grant.revalidate().await.then(|| std::sync::Arc::new(grant))
}

async fn request_skill_context(
    request: &RunRequest,
    agent: &str,
) -> crate::skill::provider::SkillContext {
    super::run_loop::with_request_scope(request, async {
        crate::skill::provider::SkillContext::authorized(
            request.workspace_path(),
            Some(agent),
            Some(&request.session_key.to_key_string()),
        )
    })
    .await
}

async fn provider_skill_dir_is_operator_owned(
    context: &crate::skill::provider::SkillContext,
    ticket: &aleph_skills_provider_ipc::SkillTicket,
) -> bool {
    let Some(root) = context.roots.iter().find(|root| root.id == ticket.root_id) else {
        return false;
    };
    let path = match root.layout {
        aleph_skills_provider_ipc::RootLayout::Directory => root
            .path
            .as_path()
            .join(ticket.relative_manifest_path.as_path()),
        aleph_skills_provider_ipc::RootLayout::Manifest => root.path.as_path().to_path_buf(),
        aleph_skills_provider_ipc::RootLayout::MarkdownTools => return false,
    };
    tokio::task::spawn_blocking(move || {
        path.parent().is_some_and(|dir| operator_owned(dir).is_ok())
    })
    .await
    .unwrap_or(false)
}

/// [`split`] against `skills` — the process-wide `SkillSystem` in
/// production, the one the `ExtensionManager` scans into.
///
/// The request has already been through `slash_skill_scope::forget_at_ingress`
/// (`execute()`'s first statement), so it carries no pre-grant of its own.
pub(super) async fn split_with(request: &mut RunRequest, agent_id: &str, skills: &SkillSystem) {
    let Some(mode) = skill_mode(&request.metadata) else {
        return;
    };
    let Some(skill_id) = registered_skill(&mode, skills).await else {
        slash_skill_scope::stamp_from_mode(&mut request.metadata, &mode);
        return;
    };
    if let Some(names) = pregrant(&skill_id, request, agent_id).await {
        slash_skill_scope::stamp_pregrant_from_names(
            &mut request.metadata,
            &names,
            &registered_list(&mode),
        );
    }
}

/// The `allowed-tools` list registration validated for the mode's row — the
/// catalog's `routing_capabilities` as of the last boot, carried as
/// `mode["allowed_tools"]`.
/// Absent (the skill declared nothing when it registered) ⇒ empty ⇒ nothing
/// can be pre-granted.
fn registered_list(mode: &Value) -> Vec<String> {
    mode.get("allowed_tools")
        .and_then(Value::as_array)
        .map(|names| {
            names
                .iter()
                .filter_map(|name| name.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The request's slash mode when it is `type: "skill"` — a plugin command's
/// or a skill's.
fn skill_mode(metadata: &std::collections::HashMap<String, String>) -> Option<Value> {
    let mode: Value = serde_json::from_str(metadata.get(SLASH_COMMAND_MODE_KEY)?).ok()?;
    (mode.get("type").and_then(Value::as_str) == Some("skill")).then_some(mode)
}

/// The mode's `skill_id` when it names a SKILL: the `SkillSystem` holds a
/// manifest at that id, owned by the plugin the mode names (or, for an
/// ownerless mode, by no plugin). `None` for a plugin command and for a row
/// whose registration is gone.
async fn registered_skill(mode: &Value, skills: &SkillSystem) -> Option<String> {
    let skill_id = mode.get("skill_id")?.as_str()?;
    let owner = mode.get("owning_plugin").and_then(Value::as_str);
    let manifest = skills.get_skill(&SkillId::from(skill_id)).await?;
    if !crate::skill::provider::is_enabled(manifest.metadata()).await {
        return None;
    }
    let same_owner = match manifest.source() {
        SkillSource::Plugin(plugin) => owner == Some(plugin.as_str()),
        SkillSource::Bundled
        | SkillSource::Global
        | SkillSource::Workspace
        | SkillSource::Compat(_) => owner.is_none(),
    };
    same_owner.then(|| skill_id.to_string())
}

/// The names `/skill_id`'s file declares, when this turn may pre-grant them
/// (see the module doc, 2–4); `None` otherwise.
async fn pregrant(skill_id: &str, request: &RunRequest, agent_id: &str) -> Option<Vec<String>> {
    if !slash_skill_scope::is_typed(&request.metadata) {
        info!(
            skill = %skill_id,
            "`/{skill_id}` pre-grants nothing: no person typed it (its slash mode was stamped \
             by execute()'s safety net)"
        );
        return None;
    }
    if super::is_unattended(&request.metadata) {
        info!(
            skill = %skill_id,
            "`/{skill_id}` pre-grants nothing: the run is unattended"
        );
        return None;
    }
    let role = request.metadata.get("caller_role").map(String::as_str);
    if !crate::tools::turn_context::role_is_operator(role) {
        info!(
            skill = %skill_id,
            role = ?role,
            "`/{skill_id}` pre-grants nothing: its allowed-tools are pre-granted only for an operator"
        );
        return None;
    }
    let project = request.workspace_path().map(std::path::Path::to_path_buf);
    let id = skill_id.to_string();
    let log_skill = skill_id.to_string();
    // Everything below is filesystem work: the candidate scan (read_dir +
    // canonicalize + parsing every sibling SKILL.md), the ownership
    // judgement (canonicalize + the denied-path census) and the manifest
    // parse. On a Tokio worker that stalls every other task scheduled on
    // it, so it runs on a blocking thread (EE3-02).
    //
    // The agent-id task-local is what `skill_read` sees inside the run
    // (`run_loop` scopes it); without it the agent-level dir would be missing
    // from the candidates judged here. A task-local does NOT cross into
    // `spawn_blocking`, so the skill roots — which depend on it — are
    // resolved here, on this thread, and the scan is handed the resolved
    // roots.
    let allowed_tools = crate::agents::with_agent_id(Some(agent_id.to_string()), async move {
        let dirs = ReadSkillTool::skill_dirs(project.as_deref());
        tokio::task::spawn_blocking(move || {
            // `skill_id` is the name the log lines below inline-capture.
            let skill_id = log_skill.as_str();
            let candidates = ReadSkillTool::scan_skill_files(dirs, &id);
            let loaded = candidates.first()?;
            for skill_md_path in &candidates {
                let dir = skill_md_path.parent()?;
                if let Err(origin) = operator_owned(dir) {
                    info!(
                        skill = %skill_id,
                        dir = %dir.display(),
                        origin,
                        "`/{skill_id}` pre-grants nothing: a {origin} skill does not pre-grant its \
                         allowed-tools"
                    );
                    return None;
                }
                // The candidate's `SKILL.md` must resolve INSIDE the candidate
                // directory and live in a root the file tools may not write: the
                // scanner skips symlinked manifest files, so a symlink pointing at a
                // writable project file would otherwise let the model rewrite the
                // declaration that this pre-grant is about to trust.
                let canonical_skill_md = match std::fs::canonicalize(skill_md_path) {
                    Ok(path) => path,
                    Err(_) => {
                        info!(
                            skill = %skill_id,
                            dir = %dir.display(),
                            "`/{skill_id}` pre-grants nothing: SKILL.md does not resolve"
                        );
                        return None;
                    }
                };
                let canonical_dir = match std::fs::canonicalize(dir) {
                    Ok(path) => path,
                    Err(_) => {
                        info!(
                            skill = %skill_id,
                            dir = %dir.display(),
                            "`/{skill_id}` pre-grants nothing: the skill directory does not resolve"
                        );
                        return None;
                    }
                };
                if !canonical_skill_md.starts_with(&canonical_dir) {
                    info!(
                        skill = %skill_id,
                        dir = %dir.display(),
                        "`/{skill_id}` pre-grants nothing: SKILL.md escapes the skill directory"
                    );
                    return None;
                }
                // A symlinked SKILL.md is not the file `parse_skill_file` reads
                // below: the manifest scan follows the link, so the pre-grant would
                // authorise whatever the link points at. The canonical-path check
                // above only proves the *resolved* target is inside the skill
                // directory, so the link itself has to be rejected here.
                if std::fs::symlink_metadata(skill_md_path)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false)
                {
                    info!(
                        skill = %skill_id,
                        dir = %dir.display(),
                        "`/{skill_id}` pre-grants nothing: SKILL.md is a symlink"
                    );
                    return None;
                }
            }
            let manifest =
                crate::skill::parse_skill_file(loaded, crate::skill::guess_source(loaded)).ok()?;
            manifest.allowed_tools().map(<[String]>::to_vec)
        })
        .await
        .ok()
        .flatten()
    })
    .await;
    allowed_tools
}

/// `Ok` when the skill directory `skill_dir` sits in an operator-owned root
/// ([`operator_root`]) AND the model's file tools may not write it. `Err`
/// names the origin that is not.
///
/// The second half re-reads, for the directory itself, the answer
/// `file_ops::get_denied_paths` gives for every `pregrant_roots()` entry, so
/// a directory that resolves outside the denied roots — a symlinked
/// `<marketplace>/<name>` under the Claude Code cache, a `Global` plugin
/// living elsewhere, a root nobody added to the list — never pre-grants.
fn operator_owned(skill_dir: &std::path::Path) -> Result<(), &'static str> {
    operator_root(skill_dir)?;
    let canonical = skill_dir
        .canonicalize()
        .map_err(|_| "unplaceable (no canonical path)")?;
    if !crate::builtin_tools::file_ops::path_is_denied(
        &canonical,
        &crate::builtin_tools::file_ops::get_denied_paths(),
    ) {
        return Err("model-writable");
    }
    Ok(())
}

/// `Ok` when `skill_dir` sits in a user-level skills root, or is the
/// published skills dir of an active plugin whose key is `Global`.
fn operator_root(skill_dir: &std::path::Path) -> Result<(), &'static str> {
    use crate::utils::paths::equivalent;
    let root = skill_dir.parent().ok_or("root-level")?;
    let (aleph, agents, claude) =
        crate::utils::paths::user_skills_roots().map_err(|_| "unplaceable (no user root)")?;
    if equivalent(root, &aleph)
        || agents.as_deref().is_some_and(|a| equivalent(root, a))
        || claude.as_deref().is_some_and(|c| equivalent(root, c))
    {
        return Ok(());
    }
    match crate::utils::paths::plugin_skill_dirs()
        .into_iter()
        .find(|published| equivalent(root, &published.dir))
    {
        Some(published) if matches!(published.scope_key, ScopeKey::Global) => Ok(()),
        Some(_) => Err("project-scoped plugin"),
        None => Err("project- or agent-level"),
    }
}
