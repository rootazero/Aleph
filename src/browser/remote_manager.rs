//! Core authorization and tool-facing routing for Browser Capability.

use std::{borrow::Cow, sync::Arc};

use aleph_browser_provider_ipc::{AuthorizedProfile, ProfileScope, Reply, Request};
use aleph_slot_api::{
    browser::{BrowserError, Engine},
    scope_id::{is_composed_id, NS_SEP, OWNER_USER_ID},
};

use crate::gateway::browser_provider::BrowserProviderRuntime;

use super::{
    backend::BrowserBackend,
    network_policy::{BrowserSsrfGuard, PolicyViolation},
    profile::{principal_profile_key, BrowserDriver, BrowserSystemConfig},
    provider_call::{provider_error, BrowserProviderCall},
    remote_backend::{RecordingDestinations, RemoteBrowserBackend},
};

/// The Gateway's tool adapter holds configuration and the provider handle.
/// Tab, engine, and driver state live in the provider generation.
#[derive(Clone)]
pub struct ProfileManager {
    runtime: Option<BrowserProviderRuntime>,
    #[cfg(test)]
    native: Option<Arc<super::manager::ProfileManager>>,
    recordings: Arc<RecordingDestinations>,
}

impl ProfileManager {
    pub fn with_runtime(runtime: Option<BrowserProviderRuntime>) -> Self {
        Self {
            runtime,
            #[cfg(test)]
            native: None,
            recordings: Arc::new(RecordingDestinations::default()),
        }
    }

    #[cfg(test)]
    pub fn new(config: BrowserSystemConfig) -> Self {
        Self::from_native(Arc::new(super::manager::ProfileManager::new(config)))
    }

    #[cfg(test)]
    pub(crate) fn from_native(native: Arc<super::manager::ProfileManager>) -> Self {
        Self {
            native: Some(native),
            ..Self::with_runtime(None)
        }
    }

    fn runtime(&self) -> Result<&BrowserProviderRuntime, BrowserError> {
        self.runtime
            .as_ref()
            .ok_or_else(|| BrowserError::ProviderFailure {
                class: aleph_slot_api::browser::BrowserFailureClass::Transport,
                detail: "Browser Provider is unavailable".into(),
            })
    }

    fn settings(&self) -> BrowserSystemConfig {
        self.runtime
            .as_ref()
            .map_or_else(BrowserSystemConfig::default, |runtime| {
                runtime.desired().settings
            })
    }

    pub fn principal_profile(
        &self,
        name: &str,
        principal: Option<&str>,
    ) -> Result<String, BrowserError> {
        #[cfg(test)]
        if let Some(native) = &self.native {
            return native.principal_profile(name, principal);
        }
        let profile = AuthorizedProfile {
            name: name.into(),
            scope: profile_scope(principal),
        };
        profile.configured_profile(&self.settings())?;
        Ok(principal_profile_key(name, principal))
    }

    fn resolved_profile(&self, key: &str) -> Result<AuthorizedProfile, BrowserError> {
        let (name, principal) = if is_composed_id(key) {
            key.rsplit_once(NS_SEP)
                .map_or((key, None), |(name, principal)| (name, Some(principal)))
        } else {
            (key, None)
        };
        let profile = AuthorizedProfile {
            name: name.into(),
            scope: profile_scope(principal),
        };
        profile.configured_profile(&self.settings())?;
        if principal_profile_key(name, principal) != key {
            return Err(BrowserError::ProfileNotFound(key.into()));
        }
        Ok(profile)
    }

    pub fn get_driver(&self, key: &str) -> Option<BrowserDriver> {
        #[cfg(test)]
        if let Some(native) = &self.native {
            return native.get_driver(key);
        }
        let profile = self.resolved_profile(key).ok()?;
        Some(profile.configured_profile(&self.settings()).ok()?.driver)
    }

    pub fn get_backend(&self, key: &str) -> Result<Arc<dyn BrowserBackend>, BrowserError> {
        #[cfg(test)]
        if let Some(native) = &self.native {
            return native.get_backend(key);
        }
        Ok(Arc::new(self.remote_backend(key)?))
    }

    pub(crate) fn remote_backend(&self, key: &str) -> Result<RemoteBrowserBackend, BrowserError> {
        let profile = self.resolved_profile(key)?;
        Ok(RemoteBrowserBackend::new(
            self.runtime()?.clone(),
            profile,
            self.recordings.clone(),
        ))
    }

    pub(crate) async fn prepare_engine(
        &self,
        backend: &dyn BrowserBackend,
        #[cfg_attr(not(test), allow(unused_variables))] key: &str,
        requested: Option<Engine>,
    ) -> Result<Option<Engine>, BrowserError> {
        if let Some(remote) = backend.as_any().downcast_ref::<RemoteBrowserBackend>() {
            return remote.prepare_engine(requested).await;
        }
        #[cfg(test)]
        if let Some(native) = &self.native {
            return native.prepare_engine(key, requested).await;
        }
        Err(BrowserError::ProviderOutcomeUnknown)
    }

    pub async fn switch_engine(
        &self,
        key: &str,
        engine: Engine,
        migrate: bool,
    ) -> Result<aleph_browser_provider_ipc::SwitchReport, BrowserError> {
        #[cfg(test)]
        if let Some(native) = &self.native {
            return native.switch_engine(key, engine, migrate).await;
        }
        let profile = self.resolved_profile(key)?;
        let call = BrowserProviderCall::new(self.runtime()?.clone(), profile.clone());
        match call
            .request(Request::SwitchEngine {
                profile,
                engine,
                migrate,
            })
            .await?
        {
            Reply::EngineSwitched { report } => Ok(report),
            _ => Err(call.unexpected_reply()),
        }
    }

    pub async fn list_profiles_for(
        &self,
        principal: Option<&str>,
    ) -> Result<Vec<(String, bool)>, BrowserError> {
        #[cfg(test)]
        if let Some(native) = &self.native {
            return Ok(native.list_profiles_for(principal));
        }
        self.list_profiles_in_scope(profile_scope(principal)).await
    }

    async fn list_profiles_in_scope(
        &self,
        scope: ProfileScope,
    ) -> Result<Vec<(String, bool)>, BrowserError> {
        let settings = self.settings();
        let owner = scope.principal().is_none();
        let configured = settings
            .configured_profiles()
            .filter(|(_, config)| owner || config.driver != BrowserDriver::ExistingSession);
        let Some((runtime, lease)) = self.runtime.as_ref().and_then(|runtime| {
            runtime
                .ready_lease_if_available()
                .map(|lease| (runtime, lease))
        }) else {
            return Ok(configured.map(|(name, _)| (name.into(), false)).collect());
        };
        let reply = runtime
            .execute(&lease, Request::ListProfiles { scope })
            .await
            .map_err(provider_error)?;
        match reply {
            Reply::Profiles { profiles } => Ok(configured
                .map(|(name, _)| {
                    let active = profiles
                        .iter()
                        .any(|(profile_name, active)| profile_name == name && *active);
                    (name.into(), active)
                })
                .collect()),
            Reply::Failed { disposition, error } => {
                Err(super::provider_call::execution_failure(disposition, error))
            }
            _ => {
                runtime.fence(&lease);
                Err(BrowserError::ProviderOutcomeUnknown)
            }
        }
    }

    pub async fn session_active(&self, key: &str) -> Result<bool, BrowserError> {
        #[cfg(test)]
        if let Some(native) = &self.native {
            return Ok(native.session_active(key));
        }
        let profile = self.resolved_profile(key)?;
        let profiles = self.list_profiles_in_scope(profile.scope).await?;
        Ok(profiles
            .into_iter()
            .any(|(name, active)| name == profile.name && active))
    }

    #[cfg(test)]
    pub(crate) fn record_fixture_activity(&self, key: &str) {
        if let Some(native) = &self.native {
            native.record_activity(key);
        }
    }

    #[cfg(test)]
    pub(crate) fn touch_fixture_tab(&self, key: &str, tab: &str) {
        if let Some(native) = &self.native {
            native.touch_tab(key, tab);
        }
    }

    #[cfg(test)]
    pub(crate) fn forget_fixture_tab(&self, key: &str, tab: &str) {
        if let Some(native) = &self.native {
            native.forget_tab(key, tab);
        }
    }

    fn guard(&self) -> BrowserSsrfGuard {
        BrowserSsrfGuard::new(self.settings().policy)
    }

    pub async fn check_url(&self, url: &str) -> Result<(), PolicyViolation> {
        #[cfg(test)]
        if let Some(native) = &self.native {
            return native.check_url(url).await;
        }
        self.guard().check_url(url).await
    }

    pub async fn check_navigation(&self, url: &str) -> Result<(), PolicyViolation> {
        #[cfg(test)]
        if let Some(native) = &self.native {
            return native.check_navigation(url).await;
        }
        self.guard().check_navigation(url).await
    }

    pub fn check_input_secret(&self, text: &str) -> Option<String> {
        #[cfg(test)]
        if let Some(native) = &self.native {
            return native.check_input_secret(text);
        }
        self.guard().check_input(text)
    }

    pub fn redact_content<'a>(&self, text: &'a str) -> Cow<'a, str> {
        #[cfg(test)]
        if let Some(native) = &self.native {
            return native.redact_content(text);
        }
        self.guard().redact_content(text)
    }
}

#[cfg(test)]
impl std::ops::Deref for ProfileManager {
    type Target = super::manager::ProfileManager;

    fn deref(&self) -> &Self::Target {
        self.native.as_deref().expect("native fixture required")
    }
}

fn profile_scope(principal: Option<&str>) -> ProfileScope {
    match principal {
        Some(id) if id != OWNER_USER_ID => ProfileScope::Principal { id: id.into() },
        _ => ProfileScope::MachineOwner,
    }
}
