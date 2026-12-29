//! Only explicit publication to the trusted user install root registers a source.
use super::*;
use crate::extension::{
    default_plugins_dir,
    plugin_state::{PluginsConfig, PLUGINS_CONFIG_FILE},
    PluginOrigin,
};

pub(crate) struct PluginPublication(Option<state::Locked>);

impl PluginPublication {
    pub(crate) fn commit(&self) -> Result<(), String> {
        if let Some(locked) = &self.0 {
            locked.save().map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

impl CommunityRegistry {
    fn plugin_config(&self) -> PathBuf {
        self.root
            .parent()
            .expect("registry has a data root")
            .join(PLUGINS_CONFIG_FILE)
    }

    pub(super) fn require_enabled(&self, source: &Source) -> Result<()> {
        if let Some(plugin) = &source.plugin {
            let config = PluginsConfig::load(&self.plugin_config())?;
            ensure!(
                config.is_enabled_for(plugin, PluginOrigin::Global),
                "sandbox plugin disabled"
            );
        }
        Ok(())
    }

    /// Stage all IDs in one locked registry image. Only the final successful
    /// directory rename permits the caller to commit this image.
    pub(crate) fn prepare_plugins(
        root: &Path,
        installs: &[(&Path, &Path)],
    ) -> Result<PluginPublication, String> {
        Self::prepare_checked(root, installs).map_err(|error| error.to_string())
    }

    fn prepare_checked(root: &Path, installs: &[(&Path, &Path)]) -> Result<PluginPublication> {
        let mut declarations = Vec::new();
        for &(candidate, destination) in installs {
            ensure!(
                destination.parent() == Some(root),
                "invalid plugin destination"
            );
            let mut unreadable = Vec::new();
            let mut candidates = crate::discovery::plugin_candidates(candidate, &mut unreadable);
            ensure!(unreadable.is_empty(), "unreadable plugin candidates");
            candidates.sort();
            for package in candidates {
                if let Some((plugin, descriptor)) = snapshot::declaration(&package)? {
                    let installed = destination.join(package.strip_prefix(candidate)?);
                    declarations.push((package, installed, plugin, descriptor));
                }
            }
        }
        if root != default_plugins_dir() {
            ensure!(
                declarations.is_empty(),
                "sandbox_adapter requires user installation"
            );
            return Ok(PluginPublication(None));
        }
        let store = Self::open()?;
        if declarations.is_empty() && !store.root.try_exists()? {
            return Ok(PluginPublication(None));
        }
        let canonical = root.canonicalize()?;
        let mut locked = store.lock()?;
        let state = &mut locked.state;
        let initial_revision = state.revision;
        for &(_, destination) in installs {
            let path = canonical.join(destination.strip_prefix(root)?);
            for id in Self::plugin_ids_under(state, &path) {
                state.idle(&id)?;
                state.revoke(&id);
                state.sources.remove(&id);
                state.record(&id, "plugin-update")?;
            }
        }
        for (package, installed, plugin, descriptor) in declarations {
            let mut source = Source {
                root: Directory::read(&package)?,
                descriptor,
                plugin: Some(plugin),
                generation: Uuid::new_v4(),
            };
            let snapshot = Snapshot::read(&store.root, &source)?;
            let id = snapshot.manifest.id;
            ensure!(!state.sources.contains_key(&id), "sandbox source conflict");
            state.idle(&id)?;
            source.root.path = canonical.join(installed.strip_prefix(root)?);
            state.sources.insert(id.clone(), source);
            state.record(&id, "plugin-install")?;
        }
        Ok(PluginPublication(
            (state.revision != initial_revision).then_some(locked),
        ))
    }

    fn plugin_ids_under(state: &State, path: &Path) -> Vec<String> {
        state
            .sources
            .iter()
            .filter(|(_, source)| source.plugin.is_some() && source.root.path.starts_with(path))
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Reconcile both sides of a preference save. A Core that died after
    /// disabling a plugin cannot resurrect old grants on the next enable.
    pub(crate) fn reconcile_plugins(
        path: &Path,
        preferences: Option<&PluginsConfig>,
    ) -> Result<()> {
        let Some(parent) = path.parent() else {
            return Ok(());
        };
        let store = Self::at(parent.to_owned());
        if store.plugin_config() != path || !store.root.try_exists()? {
            return Ok(());
        }
        let mut locked = store.lock()?;
        let state = &mut locked.state;
        let persisted;
        let config = match preferences {
            Some(c) => c,
            None => {
                persisted = PluginsConfig::load(path)?;
                &persisted
            }
        };
        let disabled: Vec<_> = state
            .sources
            .iter()
            .filter(|(id, s)| {
                s.plugin
                    .as_ref()
                    .is_some_and(|plugin| !config.is_enabled_for(plugin, PluginOrigin::Global))
                    && state
                        .bindings
                        .iter()
                        .any(|b| b.id == **id && b.grant.is_some())
            })
            .map(|(id, _)| id.clone())
            .collect();
        if !disabled.is_empty() {
            for id in disabled {
                state.revoke(&id);
                state.record(&id, "plugin-disable")?;
            }
            locked.save()?;
        }
        Ok(())
    }

    pub(crate) fn uninstall_plugin(path: &Path) -> Result<()> {
        let store = Self::open()?;
        if !store.root.try_exists()? {
            return Ok(());
        }
        let root = default_plugins_dir();
        let Ok(relative) = path.strip_prefix(&root) else {
            return Ok(());
        };
        if !(1..=2).contains(&relative.components().count())
            || !relative
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return Ok(());
        }
        let expected = root.canonicalize()?.join(relative);
        let mut locked = store.lock()?;
        let state = &mut locked.state;
        let ids = Self::plugin_ids_under(state, &expected);
        if !ids.is_empty() {
            for id in ids {
                state.revoke(&id);
                state.sources.remove(&id);
                state.record(&id, "plugin-uninstall")?;
            }
            locked.save()?;
        }
        Ok(())
    }
}
