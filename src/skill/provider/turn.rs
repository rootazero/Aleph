use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use crate::domain::skill::{SkillContent, SkillManifest};
use crate::routing::session_key::SessionKey;
use crate::skill::eligibility::EligibilityService;
use crate::skill::snapshot::SkillSnapshot;
use crate::skill::usage::{sidecar_dir_for_manifest, SkillState, UsageStore};

use super::{
    SkillAccess, SkillCatalog, SkillContext, SkillEntry, SkillProviderError, SkillsProvider,
};

tokio::task_local! {
    static TURN: Option<SkillTurn>;
}

#[derive(Clone)]
pub(crate) struct SkillTurn {
    pub provider: Arc<SkillsProvider>,
    pub context: SkillContext,
    interactive: bool,
    selected: Option<SelectedSkill>,
}

#[derive(Clone)]
struct SelectedSkill {
    id: String,
    root: String,
    digest: String,
    generation: u64,
    owner_generation: u64,
    input_revision: u64,
}

impl SelectedSkill {
    fn admitted(metadata: &HashMap<String, String>) -> Option<Self> {
        let mode: serde_json::Value = serde_json::from_str(
            metadata.get(crate::gateway::inbound_router::SLASH_COMMAND_MODE_KEY)?,
        )
        .ok()?;
        if mode.get("provider_admitted")?.as_bool() != Some(true) {
            return None;
        }
        let selection = mode.get("provider_selection")?;
        Some(Self {
            id: mode.get("skill_id")?.as_str()?.to_owned(),
            root: selection.get("root")?.as_str()?.to_owned(),
            digest: selection.get("digest")?.as_str()?.to_owned(),
            generation: selection.get("generation")?.as_u64()?,
            owner_generation: mode.get("provider_owner_generation")?.as_u64()?,
            input_revision: mode.get("provider_input_revision")?.as_u64()?,
        })
    }

    fn matches(&self, entry: &SkillEntry) -> bool {
        let summary = &entry.summary;
        summary.metadata.id.as_str() == self.id
            && summary.ticket.root_id == self.root
            && hex::encode(summary.ticket.digest) == self.digest
            && entry.provider_generation() == self.generation
            && entry.lease.owner_generation.0 == self.owner_generation
            && summary.ticket.key.input_revision == self.input_revision
    }
}

pub(crate) async fn with_turn<T>(
    key: &SessionKey,
    unattended: bool,
    metadata: &HashMap<String, String>,
    run: impl Future<Output = T>,
) -> T {
    let turn = super::current().map(|provider| {
        let project = crate::projects::current_project_root();
        let agent = crate::agents::current_agent_id();
        let context = SkillContext::authorized(
            project.as_deref(),
            agent.as_deref(),
            Some(&key.to_key_string()),
        );
        SkillTurn {
            provider,
            context,
            interactive: key.is_interactive() && !unattended,
            selected: SelectedSkill::admitted(metadata),
        }
    });
    TURN.scope(turn, run).await
}

pub(crate) fn scope_explicit_invocation<T>(
    agent: Option<&str>,
    run: impl Future<Output = T>,
) -> impl Future<Output = T> {
    let turn = agent
        .zip(super::current())
        .map(|(agent, provider)| SkillTurn {
            provider,
            context: SkillContext::authorized(None, Some(agent), None),
            interactive: false,
            selected: None,
        });
    TURN.scope(turn, run)
}

pub(crate) fn with_prepared_turn<T>(
    turn: Option<SkillTurn>,
    run: impl Future<Output = T>,
) -> impl Future<Output = T> {
    TURN.scope(turn, run)
}

pub(crate) fn current_turn() -> Option<SkillTurn> {
    TURN.try_with(Clone::clone).ok().flatten()
}

/// The exact manifest and lease that admitted a human slash command.
#[derive(Clone)]
pub(crate) struct SkillPregrant {
    pub provider: Arc<SkillsProvider>,
    pub context: SkillContext,
    pub entry: SkillEntry,
}

impl std::fmt::Debug for SkillPregrant {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SkillPregrant")
            .field("lease", &self.entry.lease)
            .finish()
    }
}

impl SkillPregrant {
    pub(crate) fn is_current(&self) -> bool {
        self.provider
            .shared
            .validate_entry(&self.context, &self.entry)
            .is_ok()
    }

    pub(crate) async fn revalidate(&self) -> bool {
        is_enabled(&self.entry.summary.metadata).await
            && self.provider.read(&self.context, &self.entry).await.is_ok()
    }
}

pub(crate) async fn admitted_entry(
    metadata: &HashMap<String, String>,
    provider: &SkillsProvider,
    context: &SkillContext,
) -> Option<SkillEntry> {
    let selected = SelectedSkill::admitted(metadata)?;
    let catalog = provider.catalog(context, SkillAccess::Passive).await.ok()?;
    catalog
        .entries
        .iter()
        .find(|entry| selected.matches(entry))
        .cloned()
}

pub(crate) async fn is_enabled(metadata: &crate::domain::skill::SkillMetadata) -> bool {
    let skills = super::super::shared_skill_system();
    let overrides = skills.inner.config.read().await;
    let setting = overrides.entries.get(metadata.id.as_str());
    let scope = setting
        .and_then(|entry| entry.scope_override.as_ref())
        .unwrap_or(&metadata.scope);
    *scope != crate::domain::skill::PromptScope::Disabled
        && !setting.is_some_and(|entry| entry.enabled == Some(false))
}

impl SkillTurn {
    pub(crate) fn passive_catalog(&self) -> Option<Arc<super::SkillCatalog>> {
        super::cached_catalog(&self.provider.shared, &self.context, false)
    }

    pub async fn prepare(
        &self,
        uses_skill_prompt: bool,
    ) -> Result<Arc<SkillCatalog>, SkillProviderError> {
        let access = if self.interactive && uses_skill_prompt {
            SkillAccess::ForegroundTurn
        } else {
            SkillAccess::Passive
        };
        let catalog = self.provider.catalog(&self.context, access).await?;
        if access == SkillAccess::ForegroundTurn {
            if let Err(error) = self.provider.reconcile_markdown_tools().await {
                tracing::warn!(%error, "Could not reconcile Skills Markdown tools");
            }
        }
        Ok(catalog)
    }

    pub async fn explicit_catalog(&self) -> Result<Arc<SkillCatalog>, SkillProviderError> {
        self.provider
            .catalog(&self.context, SkillAccess::Explicit)
            .await
    }

    pub async fn find_entry(
        &self,
        id: &crate::domain::skill::SkillId,
    ) -> Result<Option<SkillEntry>, SkillProviderError> {
        Ok(self
            .explicit_catalog()
            .await?
            .entries
            .iter()
            .find(|entry| &entry.summary.metadata.id == id)
            .cloned())
    }

    pub async fn model_can_read(&self, entry: &SkillEntry) -> bool {
        is_enabled(&entry.summary.metadata).await
            && !entry.summary.metadata.invocation.disable_model_invocation
    }

    pub async fn can_read(&self, entry: &SkillEntry) -> bool {
        if self
            .selected
            .as_ref()
            .is_some_and(|selected| selected.matches(entry))
        {
            let metadata = &entry.summary.metadata;
            return metadata.is_user_invocable() && is_enabled(metadata).await;
        }
        self.model_can_read(entry).await
    }

    pub async fn prompt_snapshot(&self) -> Option<SkillSnapshot> {
        let catalog = self
            .provider
            .catalog(&self.context, SkillAccess::Passive)
            .await
            .ok()?;
        let existing = super::super::shared_skill_system();
        let config = existing.load_or_cached_config_value().await;
        let overrides = existing.inner.config.read().await.clone();
        let evaluate = EligibilityService::new();
        let names = if catalog
            .entries
            .iter()
            .any(|entry| entry.summary.metadata.primary_env.is_some())
        {
            tokio::task::spawn_blocking(|| {
                crate::gateway::security::SharedTokenManager::global()
                    .and_then(|vault| vault.list_secret_names().ok())
                    .unwrap_or_default()
                    .into_iter()
                    .collect::<std::collections::HashSet<_>>()
            })
            .await
            .unwrap_or_default()
        } else {
            Default::default()
        };
        let mut usage = HashMap::new();
        let mut snapshot = SkillSnapshot {
            version: catalog.revision,
            prompt_budget: overrides.prompt_budget,
            ..SkillSnapshot::empty()
        };
        for entry in &catalog.entries {
            let mut metadata = entry.summary.metadata.clone();
            let override_entry = overrides.entries.get(metadata.id.as_str());
            let credential = super::super::management::SkillCredential::for_entry(entry)
                .filter(|credential| credential.in_names(&names));
            if override_entry.is_some_and(|entry| entry.enabled == Some(false))
                || !evaluate
                    .evaluate_spec_with_env(&metadata.eligibility, &config, |name| {
                        credential
                            .as_ref()
                            .is_some_and(|credential| credential.variable == name)
                    })
                    .is_eligible()
            {
                continue;
            }
            snapshot.eligible.push(metadata.id.clone());
            if let Some(scope) = override_entry.and_then(|entry| entry.scope_override.clone()) {
                metadata.scope = scope;
            }
            if !metadata.is_model_visible() {
                continue;
            }
            let archived = self
                .context
                .manifest_path(entry)
                .as_deref()
                .and_then(sidecar_dir_for_manifest)
                .is_some_and(|root| {
                    usage
                        .entry(root.to_path_buf())
                        .or_insert_with(|| UsageStore::new(root).snapshot())
                        .get(metadata.id.as_str())
                        .is_some_and(|stats| stats.state == SkillState::Archived)
                });
            if !archived {
                snapshot
                    .eligible_manifests
                    .push(SkillManifest::from_metadata(
                        metadata,
                        SkillContent::new(""),
                    ));
            }
        }
        Some(snapshot)
    }
}

impl SkillContext {
    pub(crate) fn manifest_path(&self, entry: &SkillEntry) -> Option<PathBuf> {
        use aleph_skills_provider_ipc::RootLayout;
        let ticket = &entry.summary.ticket;
        let root = self.roots.iter().find(|root| root.id == ticket.root_id)?;
        Some(match root.layout {
            RootLayout::Directory | RootLayout::MarkdownTools => root
                .path
                .as_path()
                .join(ticket.relative_manifest_path.as_path()),
            RootLayout::Manifest => root.path.as_path().to_path_buf(),
        })
    }
}
