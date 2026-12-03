//! Harness registrations, saved associations and Gateway snapshots.

use std::collections::HashMap;

use super::{
    session_closed, AcpAdapterManager, HarnessRegistration, ManagerState, SessionKey,
    SessionSnapshot,
};
use crate::acp::adapter::{AcpAdapter, AdapterMode};
use crate::acp::adapters::{CustomAcpAdapter, GenericAcpAdapter};
use crate::acp::protocol::{AcpErrorCode, AcpOperationError, AcpSessionState};
use crate::acp::session::PersistedAcpSession;
use crate::config::types::acp::{AcpAdapterEntry, TrustLevel};
use crate::error::{AlephError, Result};
use crate::sync_primitives::{Arc, Mutex};

impl HarnessRegistration {
    fn new(id: &str, config: AcpAdapterEntry) -> Self {
        let adapter = config
            .enabled
            .then(|| AcpAdapterManager::build_harness(id, &config));
        Self { config, adapter }
    }
}

impl AcpAdapterManager {
    #[must_use]
    pub fn new() -> Self {
        Self::from_entries(AcpAdapterEntry::all_presets().into_iter().collect())
    }

    #[must_use]
    pub fn from_entries(entries: HashMap<String, AcpAdapterEntry>) -> Self {
        let registrations = entries
            .into_iter()
            .filter(|(_, entry)| entry.enabled)
            .map(|(id, entry)| {
                let registration = HarnessRegistration::new(&id, entry);
                (id, registration)
            })
            .collect();
        Self {
            state: Arc::new(Mutex::new(ManagerState {
                registrations,
                ..ManagerState::default()
            })),
        }
    }

    pub(super) fn build_harness(id: &str, entry: &AcpAdapterEntry) -> Arc<dyn AcpAdapter> {
        if entry.preset.is_some() {
            Arc::new(GenericAcpAdapter::from_entry(entry))
        } else {
            Arc::new(CustomAcpAdapter::new(id.to_owned(), entry.clone()))
        }
    }

    pub(super) fn adapter(&self, id: &str) -> Option<Arc<dyn AcpAdapter>> {
        self.state().registrations.get(id)?.adapter.clone()
    }

    pub(crate) async fn admitted_adapter(&self, id: &str) -> Result<Arc<dyn AcpAdapter>> {
        let state = self.state();
        Self::admitted_registration(&state, id).cloned()
    }

    fn admitted_registration<'a>(
        state: &'a ManagerState,
        id: &str,
    ) -> Result<&'a Arc<dyn AcpAdapter>> {
        if state.stopped {
            return Err(session_closed());
        }
        let registration = state
            .registrations
            .get(id)
            .ok_or_else(|| unknown_harness(id))?;
        let adapter = registration
            .adapter
            .as_ref()
            .ok_or_else(|| unknown_harness(id))?;
        if registration.config.trust_level == TrustLevel::Disabled {
            return Err(AcpOperationError::new(
                AcpErrorCode::HarnessDenied,
                format!("Delegation to ACP harness '{id}' is disabled"),
            )
            .into());
        }
        Ok(adapter)
    }

    pub(super) fn check_registration(
        state: &ManagerState,
        id: &str,
        adapter: &Arc<dyn AcpAdapter>,
    ) -> Result<()> {
        if !Arc::ptr_eq(Self::admitted_registration(state, id)?, adapter) {
            return Err(session_closed());
        }
        Ok(())
    }

    pub(crate) fn subscribe_registrations(&self) -> tokio::sync::watch::Receiver<u64> {
        self.state().registration_changes.subscribe()
    }

    pub(crate) fn agent_registrations(&self) -> Option<(u64, Vec<(String, Arc<dyn AcpAdapter>)>)> {
        let state = self.state();
        if state.stopped {
            return None;
        }
        let agents = state
            .registrations
            .keys()
            .filter_map(|id| {
                Some((
                    id.clone(),
                    Self::admitted_registration(&state, id).ok()?.clone(),
                ))
            })
            .collect();
        let revision = *state.registration_changes.borrow();
        Some((revision, agents))
    }

    pub(crate) fn registration_is_current(&self, id: &str, adapter: &Arc<dyn AcpAdapter>) -> bool {
        Self::check_registration(&self.state(), id, adapter).is_ok()
    }

    #[cfg(test)]
    pub async fn harness_ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = self
            .state()
            .registrations
            .iter()
            .filter(|(_, registration)| registration.adapter.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
    }

    pub async fn has_harness(&self, id: &str) -> bool {
        self.adapter(id).is_some()
    }

    pub async fn display_name(&self, id: &str) -> Option<String> {
        self.adapter(id)
            .map(|adapter| adapter.display_name().to_owned())
    }

    pub async fn harness_mode(&self, id: &str) -> Option<AdapterMode> {
        self.adapter(id).map(|adapter| adapter.mode())
    }

    pub async fn available_harnesses(&self) -> Vec<String> {
        let adapters: Vec<_> = self
            .state()
            .registrations
            .iter()
            .filter_map(|(id, registration)| {
                registration
                    .adapter
                    .clone()
                    .map(|adapter| (id.clone(), adapter))
            })
            .collect();
        let mut available: Vec<_> = futures::future::join_all(
            adapters
                .into_iter()
                .map(|(id, adapter)| async move { adapter.is_available().await.then_some(id) }),
        )
        .await
        .into_iter()
        .flatten()
        .collect();
        available.sort();
        available
    }

    pub async fn is_harness_available(&self, id: &str) -> bool {
        match self.adapter(id) {
            Some(adapter) => adapter.is_available().await,
            None => false,
        }
    }

    pub async fn register_harness(&self, id: String, entry: AcpAdapterEntry) -> Result<()> {
        if !entry.enabled {
            return Err(AcpOperationError::new(
                AcpErrorCode::HarnessDenied,
                format!("Cannot register disabled harness '{id}'"),
            )
            .into());
        }
        let registration = HarnessRegistration::new(&id, entry);
        let mut state = self.state();
        if state.stopped {
            return Err(session_closed());
        }
        if state.registrations.contains_key(&id) {
            return Err(AcpOperationError::new(
                AcpErrorCode::HarnessDenied,
                format!("Harness '{id}' is already registered. Use update_harness to modify it."),
            )
            .into());
        }
        state.registrations.insert(id, registration);
        state.publish_registrations();
        Ok(())
    }

    pub async fn unregister_harness(&self, id: &str) -> Result<()> {
        if AcpAdapterEntry::is_preset_id(id) {
            return Err(AcpOperationError::new(
                AcpErrorCode::HarnessDenied,
                format!("Cannot unregister preset harness '{id}'. Disable it via update_harness instead."),
            ).into());
        }
        let reservations = {
            let mut state = self.state();
            if state.stopped {
                return Err(session_closed());
            }
            if state.registrations.remove(id).is_none() {
                return Err(unknown_harness(id));
            }
            state.publish_registrations();
            self.withdraw_slots(&mut state, Some(id), true)
        };
        self.finish_retirements(reservations).await
    }

    pub async fn update_harness(&self, id: &str, entry: AcpAdapterEntry) -> Result<()> {
        let registration = HarnessRegistration::new(id, entry);
        let reservations = {
            let mut state = self.state();
            if state.stopped {
                return Err(session_closed());
            }
            let existing = state
                .registrations
                .get_mut(id)
                .ok_or_else(|| unknown_harness(id))?;
            *existing = registration;
            state.publish_registrations();
            self.withdraw_slots(&mut state, Some(id), true)
        };
        self.finish_retirements(reservations).await
    }

    pub async fn get_config(&self, id: &str) -> Option<AcpAdapterEntry> {
        self.state()
            .registrations
            .get(id)
            .map(|registration| registration.config.clone())
    }

    pub async fn list_configs(&self) -> Vec<(String, AcpAdapterEntry)> {
        let mut configs: Vec<_> = self
            .state()
            .registrations
            .iter()
            .map(|(id, registration)| (id.clone(), registration.config.clone()))
            .collect();
        configs.sort_by(|a, b| a.0.cmp(&b.0));
        configs
    }

    pub async fn set_persistence_hook(&self, hook: crate::acp::PersistenceHook) {
        self.state().persistence_hook = Some(hook);
    }

    pub async fn set_gateway_change_hook(&self, hook: crate::acp::GatewayChangeHook) {
        self.state().gateway_change_hook = Some(hook);
    }

    /// Index saved associations without starting adapter processes.
    pub fn index_saved_sessions(&self, persisted: Vec<PersistedAcpSession>) -> usize {
        let mut state = self.state();
        if state.stopped {
            return 0;
        }
        let mut indexed = 0;
        for record in persisted {
            let key = SessionKey::with_name(
                &record.harness_id,
                &record.cwd,
                record.session_name.as_deref(),
            );
            let slot = state.slots.entry(key).or_default();
            if slot.live.is_none() && slot.saved_id.is_none() && !slot.retiring {
                slot.saved_id = Some(record.acp_session_id);
                indexed += 1;
            }
        }
        if indexed != 0 {
            state.publish(None);
        }
        indexed
    }

    /// Snapshot without waiting for an active prompt to release the session.
    pub async fn list_sessions(&self) -> Vec<SessionSnapshot> {
        let state = self.state();
        let mut snapshots = Vec::new();
        for (key, slot) in &state.slots {
            let (alive, session_state) = match slot.live.as_ref() {
                Some(entry) if !entry.closed.is_cancelled() => match entry.session.try_lock() {
                    Ok(mut session) => {
                        let alive = session.is_alive();
                        (
                            alive,
                            if alive {
                                session.state()
                            } else {
                                AcpSessionState::Error
                            },
                        )
                    }
                    Err(_) => (true, AcpSessionState::Busy),
                },
                _ if slot.saved_id.is_some() => {
                    let state = if slot.load_failure.is_some() {
                        AcpSessionState::Error
                    } else {
                        AcpSessionState::Dormant
                    };
                    (false, state)
                }
                _ => continue,
            };
            snapshots.push(SessionSnapshot {
                harness_id: key.harness_id.clone(),
                cwd: key.cwd.to_string_lossy().into_owned(),
                session_name: key.session_name_opt().map(str::to_owned),
                acp_session_id: slot.saved_id.clone(),
                alive,
                state: session_state,
                load_error: slot.load_failure.clone(),
            });
        }
        snapshots.sort_by(|a, b| {
            a.harness_id
                .cmp(&b.harness_id)
                .then(a.cwd.cmp(&b.cwd))
                .then(a.session_name.cmp(&b.session_name))
        });
        snapshots
    }
}

fn unknown_harness(id: &str) -> AlephError {
    AcpOperationError::new(
        AcpErrorCode::HarnessNotFound,
        format!("Unknown ACP harness: '{id}'"),
    )
    .into()
}
