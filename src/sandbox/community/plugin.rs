//! Only explicit publication to the trusted user install root registers a source.
use super::*;
use crate::extension::{
    default_plugins_dir,
    plugin_state::{PluginsConfig, PLUGINS_CONFIG_FILE},
    PluginOrigin,
};

pub(crate) struct PluginPublication(Option<state::Locked>);

impl PluginPublication {
    pub(crate) fn commit(self) -> Result<(), String> {
        if let Some(locked) = self.0 {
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

    /// Validate and reserve the ID before rename. Keep the registry locked
    /// through publication so even another Core cannot select the old owner.
    pub(crate) fn prepare_plugin(
        candidate: &Path,
        destination: &Path,
    ) -> Result<PluginPublication, String> {
        Self::prepare_checked(candidate, destination).map_err(|error| error.to_string())
    }

    fn prepare_checked(candidate: &Path, destination: &Path) -> Result<PluginPublication> {
        let declaration = snapshot::declaration(candidate)?;
        let parent = destination.parent().context("missing plugin root")?;
        if parent != default_plugins_dir() {
            ensure!(
                declaration.is_none(),
                "sandbox_adapter requires user installation"
            );
            return Ok(PluginPublication(None));
        }
        let store = Self::open()?;
        if declaration.is_none() && !store.root.try_exists()? {
            return Ok(PluginPublication(None));
        }
        let path = parent
            .canonicalize()?
            .join(destination.file_name().context("missing plugin name")?);
        let mut locked = store.lock()?;
        let state = &mut locked.state;
        let previous = state
            .sources
            .iter()
            .find(|(_, source)| source.plugin.is_some() && source.root.path == path)
            .map(|(id, _)| id.clone());
        if let Some(id) = previous.as_ref() {
            state.idle(id)?;
            state.revoke(id);
            state.sources.remove(id);
            state.record(id, "plugin-update")?;
        }
        if let Some((plugin, descriptor)) = declaration {
            let mut source = Source {
                root: Directory::read(candidate)?,
                descriptor,
                plugin: Some(plugin),
                generation: Uuid::new_v4(),
            };
            let snapshot = Snapshot::read(&store.root, &source)?;
            let id = snapshot.manifest.id;
            ensure!(!state.sources.contains_key(&id), "sandbox source conflict");
            state.idle(&id)?;
            source.root.path = path;
            state.sources.insert(id.clone(), source);
            state.record(&id, "plugin-install")?;
        } else if previous.is_none() {
            return Ok(PluginPublication(None));
        }
        Ok(PluginPublication(Some(locked)))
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
        let Some(parent) = path.parent() else {
            return Ok(());
        };
        if parent != default_plugins_dir() {
            return Ok(());
        }
        let expected = parent
            .canonicalize()?
            .join(path.file_name().context("missing plugin directory")?);
        let mut locked = store.lock()?;
        let state = &mut locked.state;
        if let Some(id) = state
            .sources
            .iter()
            .find(|(_, s)| s.plugin.is_some() && s.root.path == expected)
            .map(|(id, _)| id.clone())
        {
            state.revoke(&id);
            state.sources.remove(&id);
            state.record(&id, "plugin-uninstall")?;
            locked.save()?;
        }
        Ok(())
    }
}
