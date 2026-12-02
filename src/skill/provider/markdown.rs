use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::capability::ownership::VisibilityScope;
use crate::tools::markdown_skill::{
    markdown_skill_registry_owner, parse_markdown_tool, MarkdownCliTool,
};

use super::{SkillAccess, SkillContext, SkillProviderError, SkillsProvider};

#[derive(Default)]
pub(super) struct MarkdownBindings {
    catalog_revision: Option<u64>,
    scope: Option<VisibilityScope>,
    digests: BTreeMap<String, [u8; 32]>,
}

impl MarkdownBindings {
    pub(super) fn clear(&mut self) {
        self.replace(0, BTreeMap::new());
        self.catalog_revision = None;
        self.scope = None;
    }

    pub(super) fn withdraw(&mut self, scope: Option<&VisibilityScope>) {
        if scope.is_none() || scope == self.scope.as_ref() {
            self.clear();
        }
    }

    fn replace(&mut self, revision: u64, tools: BTreeMap<String, ([u8; 32], MarkdownCliTool)>) {
        let mut owner = markdown_skill_registry_owner()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.digests.retain(|name, _| {
            if tools.contains_key(name) {
                return true;
            }
            owner.remove(name);
            false
        });
        for (name, (digest, tool)) in tools {
            if self.digests.get(&name) == Some(&digest) {
                continue;
            }
            if let Err(error) = owner.install_or_replace(Arc::new(tool)) {
                tracing::warn!(%error, tool = %name, "Markdown CLI tool binding refused");
                owner.remove(&name);
                self.digests.remove(&name);
            } else {
                self.digests.insert(name, digest);
            }
        }
        self.catalog_revision = Some(revision);
    }
}

impl SkillsProvider {
    /// Materialize the canonical Tool bindings from the provider's observation
    /// of the native Markdown tool root. Project and plugin roots are reserved
    /// for prompt skills and do not grant Tool registration authority.
    pub(crate) async fn reconcile_markdown_tools(&self) -> Result<(), SkillProviderError> {
        self.refresh_markdown_tools(None).await.map(|_| ())
    }

    pub(crate) async fn installed_markdown_tools(
        &self,
        install_root: &Path,
    ) -> Result<Vec<MarkdownCliTool>, SkillProviderError> {
        self.refresh_markdown_tools(Some(install_root)).await
    }

    #[allow(deprecated)] // The existing Markdown CLI parser still returns AlephSkillSpec.
    async fn refresh_markdown_tools(
        &self,
        install_root: Option<&Path>,
    ) -> Result<Vec<MarkdownCliTool>, SkillProviderError> {
        let context = SkillContext::markdown_tools();
        let catalog = self.catalog(&context, SkillAccess::Explicit).await?;
        if install_root.is_none()
            && self
                .shared
                .with_data(|data| data.markdown.catalog_revision == Some(catalog.revision))
        {
            return Ok(Vec::new());
        }
        let mut tools = BTreeMap::new();
        let mut paths = BTreeMap::<String, (PathBuf, MarkdownCliTool)>::new();
        for entry in &catalog.entries {
            let document = self.read(&context, entry).await?;
            let Ok(spec) = parse_markdown_tool(&document.source_text) else {
                continue;
            };
            let shorthand = entry
                .summary
                .ticket
                .relative_manifest_path
                .as_path()
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.to_ascii_lowercase().ends_with(".skill.md"));
            if !shorthand && spec.metadata.aleph.is_none() {
                continue;
            }
            let name = spec.name.clone();
            let tool = MarkdownCliTool::new(spec);
            if let (Some(root), Some(path)) = (install_root, context.manifest_path(entry)) {
                if path.starts_with(root) {
                    paths.insert(name.clone(), (path, tool.clone()));
                }
            }
            tools
                .entry(name)
                .or_insert((entry.summary.ticket.digest, tool));
        }
        self.shared.with_data(|data| {
            if data
                .cache
                .get(&context)
                .is_none_or(|current| !Arc::ptr_eq(&current, &catalog))
            {
                return Err(SkillProviderError::Stale);
            }
            data.markdown.replace(catalog.revision, tools);
            data.markdown.scope = Some(context.visibility);
            Ok(paths
                .into_iter()
                .filter_map(|(name, (_, tool))| {
                    data.markdown.digests.contains_key(&name).then_some(tool)
                })
                .collect())
        })
    }
}
