use std::path::{Path, PathBuf};

use aleph_skills_provider_ipc::{manifest_digest, RootLayout, RootSpec};

use crate::acp::manager::SessionKey;
use crate::capability::ownership::VisibilityScope;
use crate::domain::skill::{CompatRoot, PluginId, SkillSource};
use crate::extension::visibility::VisibilityCtx;
use crate::utils::paths;

use super::SkillContext;

impl SkillContext {
    pub(super) fn markdown_tools() -> Self {
        let mut roots = Vec::new();
        if let Ok(path) = paths::get_skills_dir() {
            push(
                &mut roots,
                path,
                SkillSource::Global,
                RootLayout::MarkdownTools,
                true,
            );
        }
        Self::new(
            VisibilityScope {
                session: Some(SessionKey::with_name(
                    "aleph",
                    "",
                    Some("skills-markdown-tools"),
                )),
                ..Default::default()
            },
            roots,
        )
    }

    /// Derive the catalog partition from an already authorized run or RPC.
    /// An absent workspace is global, so a daemon's working directory cannot
    /// implicitly introduce project or plugin roots.
    pub(crate) fn authorized(
        project: Option<&Path>,
        agent: Option<&str>,
        session: Option<&str>,
    ) -> Self {
        let project =
            project.map(|path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf()));
        let workspace = project.as_ref().map(|root| {
            // The private worker keeps the exact native path. A lossless key
            // also prevents two non-Unicode workspaces from sharing leases.
            hex::encode(manifest_digest(root.as_os_str().as_encoded_bytes()))
        });
        let visibility = VisibilityScope {
            principal: crate::gateway::visibility::ambient_principal(),
            workspace,
            session: session.map(|name| SessionKey::with_name("aleph", "", Some(name))),
            ..Default::default()
        };
        let plugin_revision = super::current().map(|provider| provider.plugin_revision());
        let mut context = Self::new(visibility, authorized_roots(project.as_deref(), agent));
        context.plugin_revision = plugin_revision;
        context
    }
}

fn authorized_roots(project: Option<&Path>, agent: Option<&str>) -> Vec<RootSpec> {
    let mut roots = Vec::new();
    if let Some(agent) = agent.filter(|agent| paths::is_safe_agent_id(agent)) {
        if let Ok(config) = paths::get_config_dir() {
            directory(
                &mut roots,
                config.join("agents").join(agent).join("skills"),
                SkillSource::Global,
            );
        }
    }
    if let Some(project) = project {
        let root = paths::project_resource_root(project);
        for path in paths::collect_project_skills_dirs(project, Some(&root)) {
            // The provider compares source priority before scan order. All
            // authorized project roots must tie for the nearest layer to win.
            directory(&mut roots, path, SkillSource::Workspace);
        }
    }
    if let Ok((global, agents, claude)) = paths::user_skills_roots() {
        directory(&mut roots, global, SkillSource::Global);
        if let Some(path) = agents {
            directory(&mut roots, path, SkillSource::Compat(CompatRoot::Agents));
        }
        if let Some(path) = claude {
            directory(&mut roots, path, SkillSource::Compat(CompatRoot::Claude));
        }
    }
    let visibility = VisibilityCtx {
        project_root: project.map(Path::to_path_buf),
    };
    if let Some(manager) = crate::extension::try_extension_manager() {
        for plugin in paths::plugin_skill_dirs() {
            if !manager.plugin_visible(&plugin.runtime_key(), &visibility) {
                continue;
            }
            let Ok(install_root) = plugin.plugin_root.canonicalize() else {
                continue;
            };
            let Ok(path) = plugin.dir.canonicalize() else {
                continue;
            };
            if !path.starts_with(install_root)
                || (plugin.exact_file && !plugin.selected_file_is_current())
            {
                continue;
            }
            let source = SkillSource::Plugin(PluginId::new(plugin.plugin_id));
            let layout = if plugin.exact_file {
                RootLayout::Manifest
            } else {
                RootLayout::Directory
            };
            push(&mut roots, path, source, layout, false);
        }
    }
    roots
}

#[test]
fn directory_layers_near_compat_skills_have_equal_priority_to_parent_native_skills() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let child = root.join("child");
    let outer = root.join(".aleph/skills");
    let inner = child.join(".agent/skills");
    for dir in [root.join(".git"), outer.clone(), inner.clone()] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let roots = authorized_roots(Some(&child), None);
    assert_eq!(roots[0].path.as_path(), inner);
    assert_eq!(roots[1].path.as_path(), outer);
    assert_eq!(roots[0].source.priority(), roots[1].source.priority());
}

pub(super) fn ordinary_usage_roots() -> Vec<PathBuf> {
    let Ok((native, agents, claude)) = paths::user_skills_roots() else {
        return Vec::new();
    };
    std::iter::once(native)
        .chain(agents)
        .chain(claude)
        .collect()
}

fn directory(roots: &mut Vec<RootSpec>, path: PathBuf, source: SkillSource) {
    push(roots, path, source, RootLayout::Directory, true);
}

fn push(
    roots: &mut Vec<RootSpec>,
    path: PathBuf,
    source: SkillSource,
    layout: RootLayout,
    optional: bool,
) {
    if !path.is_absolute() {
        return;
    }
    let path = path.into();
    let key = serde_json::to_vec(&(&path, &source, layout)).expect("Skills root serializes");
    let id = hex::encode(manifest_digest(&key));
    if !roots.iter().any(|root| root.id == id) {
        roots.push(RootSpec {
            id,
            path,
            source,
            layout,
            optional,
        });
    }
}
