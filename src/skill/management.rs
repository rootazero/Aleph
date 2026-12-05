//! Authorized Skills mutations and status built from the provider's catalog.

use std::io;
use std::path::Path;
use std::sync::Arc;

use aleph_skills_provider_ipc::{manifest_digest, RootLayout, MAX_MANIFEST_BYTES};

use crate::domain::skill::{SkillContent, SkillManifest, SkillSource};
use crate::gateway::security::SharedTokenManager;

use super::provider::{
    SkillAccess, SkillCatalogChange, SkillContext, SkillEntry, SkillProviderError, SkillsProvider,
};
use super::{
    shared_skill_system, CoOccurrenceLog, InstallResult, SkillConfigUpdate, SkillStatusEntry,
    UsageStore,
};

#[derive(Debug, thiserror::Error)]
pub(crate) enum ManagementError {
    #[error(transparent)]
    Provider(#[from] SkillProviderError),
    #[error("skill '{0}' is absent from the current catalog")]
    Missing(String),
    #[error("skill activation changed; read the current revision and retry")]
    ActivationConflict,
    #[error("this skill has no credential to store")]
    NoCredential,
    #[error("skill credential is empty")]
    EmptyCredential,
    #[error("the local Vault is unavailable")]
    Vault,
    #[error("skill settings failed to save and the Vault credential could not be restored")]
    CredentialRollback,
    #[error("this skill is managed by its source and cannot be removed here")]
    SourceManaged,
    #[error("could not update skill files: {0}")]
    Io(#[from] io::Error),
}

pub(crate) struct Management<'a> {
    provider: &'a Arc<SkillsProvider>,
    context: SkillContext,
}

impl<'a> Management<'a> {
    pub(crate) fn global(provider: &'a Arc<SkillsProvider>) -> Self {
        Self::scoped(provider, SkillContext::authorized(None, None, None))
    }

    pub(crate) fn scoped(provider: &'a Arc<SkillsProvider>, context: SkillContext) -> Self {
        Self { provider, context }
    }

    pub(crate) async fn status(
        &self,
        refresh: bool,
    ) -> Result<Vec<SkillStatusEntry>, ManagementError> {
        let access = if refresh {
            SkillAccess::Explicit
        } else {
            SkillAccess::Passive
        };
        self.observe_status(access)
            .await
            .map(|(entries, _)| entries)
    }

    pub(crate) async fn observe_status(
        &self,
        access: SkillAccess,
    ) -> Result<(Vec<SkillStatusEntry>, u64), ManagementError> {
        let catalog = self.provider.catalog(&self.context, access).await?;
        let mut rows = Vec::with_capacity(catalog.entries.len());
        for entry in &catalog.entries {
            rows.push(self.status_entry(entry).await);
        }
        rows.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
        Ok((rows, catalog.revision))
    }

    pub(crate) async fn activation_entries(
        &self,
    ) -> Result<Vec<(SkillEntry, bool)>, ManagementError> {
        let catalog = self
            .provider
            .catalog(&self.context, SkillAccess::Explicit)
            .await?;
        if catalog.entries.is_empty() {
            return Ok(Vec::new());
        }
        let config = shared_skill_system().inner.config.read().await;
        Ok(catalog
            .entries
            .iter()
            .map(|entry| (entry.clone(), Self::activation(&config, entry)))
            .collect())
    }

    fn activation(config: &super::config::SkillsConfig, entry: &SkillEntry) -> bool {
        config
            .get_entry(&entry.summary.metadata.id)
            .and_then(|item| item.enabled)
            != Some(false)
    }

    pub(crate) async fn set_activation(
        &self,
        id: &str,
        enabled: bool,
        current: impl Fn(&SkillEntry, bool) -> bool,
    ) -> Result<(SkillEntry, bool), ManagementError> {
        let entry = self.find(id).await?;
        let system = shared_skill_system();
        let mut config = system.inner.config.write().await;
        let old = Self::activation(&config, &entry);
        if !current(&entry, old) {
            return Err(ManagementError::ActivationConflict);
        }
        if old != enabled {
            let mut next = config.clone();
            next.apply_update(
                &entry.summary.metadata.id,
                SkillConfigUpdate::SetEnabled(enabled),
            );
            next.save(&system.inner.config_path)?;
            *config = next;
            drop(config);
            self.provider.invalidate(SkillCatalogChange::All);
        }
        Ok((entry, old != enabled))
    }

    async fn status_entry(&self, entry: &SkillEntry) -> SkillStatusEntry {
        let system = shared_skill_system();
        let config_value = system.load_or_cached_config_value().await;
        let manifest =
            SkillManifest::from_metadata(entry.summary.metadata.clone(), SkillContent::new(""));
        let id = manifest.id().as_str().to_owned();
        let path = self.context.manifest_path(entry);
        let vault_key = SkillCredential::for_entry(entry);
        let (usage, stored_secret) = tokio::task::spawn_blocking(move || {
            let usage = path
                .as_deref()
                .and_then(super::usage::sidecar_dir_for_manifest)
                .and_then(|root| UsageStore::new(root).get(&id));
            let stored = vault_key.is_some_and(|binding| binding.read().is_some());
            (usage, stored)
        })
        .await
        .unwrap_or_default();
        let stored_env = manifest.primary_env().filter(|_| stored_secret);
        let eligibility = system.inner.eligibility.evaluate_spec_with_env(
            manifest.eligibility(),
            &config_value,
            |name| stored_env == Some(name),
        );
        let config = system.inner.config.read().await;
        SkillStatusEntry::build(
            &manifest,
            &eligibility,
            config.get_entry(manifest.id()),
            stored_secret || super::SkillSystem::api_key_present(&manifest),
            usage,
        )
    }

    async fn find(&self, id: &str) -> Result<SkillEntry, ManagementError> {
        self.provider
            .catalog(&self.context, SkillAccess::Explicit)
            .await?
            .entries
            .iter()
            .find(|entry| entry.summary.metadata.id.as_str() == id)
            .cloned()
            .ok_or_else(|| ManagementError::Missing(id.to_owned()))
    }

    pub(crate) async fn update(
        &self,
        id: &str,
        updates: Vec<SkillConfigUpdate>,
        api_key: Option<String>,
    ) -> Result<SkillStatusEntry, ManagementError> {
        let entry = self.find(id).await?;
        let credential = match api_key {
            Some(value) if value.trim().is_empty() => return Err(ManagementError::EmptyCredential),
            Some(value) => Some((
                SkillCredential::for_entry(&entry)
                    .ok_or(ManagementError::NoCredential)?
                    .key,
                SharedTokenManager::global().ok_or(ManagementError::Vault)?,
                zeroize::Zeroizing::new(value),
            )),
            None => None,
        };
        let system = shared_skill_system();
        if let Some((key, vault, value)) = credential {
            let provider = self.provider.clone();
            let id = entry.summary.metadata.id.clone();
            let caller = crate::gateway::caller_identity::current_caller_user();
            tokio::spawn(async move {
                let audit_key = key.clone();
                let mut config = system.inner.config.write().await;
                let config_changed = !updates.is_empty();
                let mut next = config.clone();
                for update in updates {
                    next.apply_update(&id, update);
                }
                let path = system.inner.config_path.clone();
                let result = tokio::task::spawn_blocking(move || {
                    let previous = vault.get_secret(&key).map_err(|_| ManagementError::Vault)?;
                    vault
                        .store_secret(&key, &value)
                        .map_err(|_| ManagementError::Vault)?;
                    if config_changed {
                        if let Err(error) = next.save(&path) {
                            let restored = if let Some(previous) = previous {
                                vault.store_secret(&key, previous.expose())
                            } else {
                                vault.delete_secret(&key).map(|_| ())
                            };
                            restored.map_err(|_| ManagementError::CredentialRollback)?;
                            return Err(error.into());
                        }
                    }
                    Ok(next)
                })
                .await
                .map_err(io::Error::other)?;
                if matches!(result, Err(ManagementError::CredentialRollback)) {
                    provider.invalidate(SkillCatalogChange::All);
                }
                *config = result?;
                drop(config);
                provider.invalidate(SkillCatalogChange::All);
                if let Some(log) = crate::security::audit::global() {
                    log.log(crate::security::audit::AuditEntry::authority_change(
                        caller,
                        format!("skills.update: stored key '{audit_key}'"),
                    ))
                    .await;
                }
                Ok::<_, ManagementError>(())
            })
            .await
            .map_err(io::Error::other)??;
        } else if !updates.is_empty() {
            system
                .persist_settings(&entry.summary.metadata.id, updates)
                .await?;
            self.provider.invalidate(SkillCatalogChange::All);
        }
        Ok(self.status_entry(&entry).await)
    }

    pub(crate) async fn install_dependency(
        &self,
        id: &str,
        spec_id: Option<&str>,
    ) -> Result<(InstallResult, SkillStatusEntry), ManagementError> {
        let entry = self.find(id).await?;
        let document = self.provider.read(&self.context, &entry).await?;
        let result = shared_skill_system()
            .execute_install(
                document.manifest.id(),
                document.manifest.install_specs(),
                spec_id,
            )
            .await;
        self.provider.invalidate(SkillCatalogChange::All);
        Ok((result.into(), self.status_entry(&entry).await))
    }

    pub(crate) async fn remove(&self, id: &str) -> Result<(), ManagementError> {
        let entry = self.find(id).await?;
        let root = self
            .context
            .roots
            .iter()
            .find(|root| root.id == entry.summary.ticket.root_id)
            .filter(|root| {
                root.layout == RootLayout::Directory
                    && matches!(root.source, SkillSource::Global | SkillSource::Workspace)
            })
            .ok_or(ManagementError::SourceManaged)?;
        let root_path = root.path.as_path().to_path_buf();
        let document = self.provider.read(&self.context, &entry).await?;
        let relative_path = entry
            .summary
            .ticket
            .relative_manifest_path
            .as_path()
            .to_path_buf();
        let digest = entry.summary.ticket.digest;
        let id = document.manifest.id().as_str().to_owned();
        tokio::task::spawn_blocking(move || {
            remove_current_manifest(&root_path, &relative_path, digest)?;
            UsageStore::new(&root_path).forget(&id);
            CoOccurrenceLog::new(&root_path).forget(&id);
            Ok::<_, ManagementError>(())
        })
        .await
        .map_err(io::Error::other)??;
        self.provider.invalidate(SkillCatalogChange::All);
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct SkillCredential {
    pub(crate) variable: String,
    key: String,
}

impl SkillCredential {
    pub(crate) fn for_entry(entry: &SkillEntry) -> Option<Self> {
        let metadata = &entry.summary.metadata;
        let variable = metadata.primary_env.as_deref()?;
        if variable.is_empty() || variable.contains(['=', '\0']) {
            return None;
        }
        let identity = serde_json::to_vec(&(
            metadata.id.as_str(),
            &entry.summary.ticket.root_id,
            variable,
        ))
        .expect("skill credential identity serializes");
        Some(Self {
            variable: variable.to_owned(),
            key: format!("skill_{}", hex::encode(&manifest_digest(&identity)[..16])),
        })
    }

    pub(crate) fn in_names(&self, names: &std::collections::HashSet<String>) -> bool {
        names.contains(&self.key)
    }

    pub(crate) fn read(&self) -> Option<crate::secrets::DecryptedSecret> {
        SharedTokenManager::global()?
            .get_secret(&self.key)
            .ok()
            .flatten()
            .filter(|secret| !secret.expose().is_empty())
    }
}

fn remove_current_manifest(
    root: &Path,
    relative: &Path,
    expected: [u8; 32],
) -> Result<(), ManagementError> {
    use std::io::Read as _;
    let canonical = root.canonicalize()?;
    let mut path = canonical;
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return Err(ManagementError::SourceManaged);
        };
        path.push(name);
        if std::fs::symlink_metadata(&path)?.file_type().is_symlink() {
            return Err(ManagementError::SourceManaged);
        }
    }
    let parent = relative
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str());
    if parent.is_some_and(|name| {
        crate::bundled::manifest::InstallRegistry::load(root)
            .and_then(|registry| registry.skills.get(name).cloned())
            .is_some_and(|entry| entry.is_system_owned())
    }) {
        return Err(ManagementError::SourceManaged);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)?
        .take((MAX_MANIFEST_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_MANIFEST_BYTES || manifest_digest(&bytes) != expected {
        return Err(SkillProviderError::Stale.into());
    }
    std::fs::remove_file(path)?;
    Ok(())
}
