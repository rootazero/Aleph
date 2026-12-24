//! Core admission records for outbound MCP definitions.

use std::collections::HashMap;

use aleph_mcp_provider_ipc::ConnectionKey;
use tokio::sync::{watch, Mutex, Notify, OnceCell};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    extension::{plugin_target::PluginAccess, visibility::ScopeKey},
    sync_primitives::Arc,
};

use super::{provider_binding::McpBinding, provider_credentials::OAuthGrant, McpManagerConfig};

pub(super) struct LiveBinding {
    pub(super) binding: McpBinding,
    pub(super) oauth: Option<OAuthGrant>,
    pub(super) sampling: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DefinitionOwner {
    Persisted,
    Transient { scope: ScopeKey, token: Uuid },
}

impl DefinitionOwner {
    fn scope(&self) -> &ScopeKey {
        match self {
            Self::Persisted => &ScopeKey::Global,
            Self::Transient { scope, .. } => scope,
        }
    }
}

/// A definition can be known and visible without having any active connection.
pub(super) struct Definition {
    pub(super) config: McpManagerConfig,
    pub(super) owner: DefinitionOwner,
    stopped: bool,
    dedicated: bool,
    attempt: Option<Arc<Attempt>>,
    scope_token: Uuid,
    owner_token: Uuid,
}

/// The stop fence is synchronous. Transport start/cleanup serialize only for
/// this server, so a slow handshake cannot block unrelated definitions.
pub(super) struct Attempt {
    generation: u64,
    pub(super) dedicated: bool,
    pub(super) cancelled: CancellationToken,
    pub(super) transport: Mutex<()>,
    pub(super) live: OnceCell<LiveBinding>,
    pub(super) catalog_changed: Notify,
    result: watch::Sender<Option<Result<(), String>>>,
    scope_token: Uuid,
    owner_token: Uuid,
}

impl Attempt {
    pub(super) fn complete(&self, result: Result<(), String>) {
        self.result.send_replace(Some(result));
    }

    pub(super) async fn wait(&self) -> Result<(), String> {
        let mut result = self.result.subscribe();
        tokio::select! {
            biased;
            outcome = result.wait_for(Option::is_some) => {
                outcome.expect("attempt owns its result sender").as_ref().expect("start finished").clone()
            }
            () = self.cancelled.cancelled() => Err("MCP connection admission ended".into()),
        }
    }

    pub(super) fn key(&self, provider_generation: u64, server_id: &str) -> ConnectionKey {
        ConnectionKey {
            provider_generation,
            connection_generation: self.generation,
            scope_token: self.scope_token.to_string(),
            owner_token: self.owner_token.to_string(),
            server_id: server_id.to_owned(),
        }
    }
}

#[derive(Default)]
pub(super) struct Definitions {
    servers: HashMap<String, Definition>,
    next_generation: u64,
    server_enabled: std::collections::BTreeMap<String, bool>,
}

impl Definitions {
    pub(super) fn get(&self, id: &str) -> Option<&Definition> {
        self.servers.get(id)
    }

    pub(super) fn restrict_callbacks(&mut self, id: &str) -> bool {
        let Some(row) = self.servers.get_mut(id) else {
            return false;
        };
        // A handshake already in flight may have advertised sampling. Only a
        // completed connection known to have started without it can be adopted.
        if row.attempt.as_ref().is_some_and(|attempt| {
            !attempt.dedicated && attempt.live.get().is_none_or(|live| live.sampling)
        }) {
            return false;
        }
        row.dedicated = true;
        true
    }

    pub(super) fn active_persisted(&self, id: &str) -> Option<&Definition> {
        self.get(id).filter(|row| {
            row.owner == DefinitionOwner::Persisted
                && !row.stopped
                && self.server_enabled.get(id) != Some(&false)
        })
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &Definition> {
        self.servers.values()
    }

    pub(super) fn apply_server_activation(
        &mut self,
        enabled: &std::collections::BTreeMap<String, bool>,
    ) {
        if &self.server_enabled == enabled {
            return;
        }
        self.server_enabled = enabled.clone();
        for (id, row) in &self.servers {
            if self.server_enabled.get(id) == Some(&false) {
                Self::cancel(row.attempt.as_ref());
            }
        }
    }

    /// A persisted edit may replace a persisted row. Replacing a plugin's row
    /// requires the token returned for that exact registration.
    pub(super) fn insert(
        &mut self,
        config: McpManagerConfig,
        owner: DefinitionOwner,
    ) -> Result<(), &'static str> {
        if self
            .servers
            .get(&config.id)
            .is_some_and(|row| row.owner != owner)
        {
            return Err("MCP server ID is owned by another definition");
        }
        let id = config.id.clone();
        let row = Definition {
            config,
            owner,
            stopped: false,
            dedicated: false,
            attempt: None,
            scope_token: Uuid::new_v4(),
            owner_token: Uuid::new_v4(),
        };
        if let Some(old) = self.servers.insert(id, row) {
            Self::cancel(old.attempt.as_ref());
        }
        Ok(())
    }

    pub(super) fn remove(&mut self, id: &str, owner: &DefinitionOwner) -> bool {
        if !self.servers.get(id).is_some_and(|row| &row.owner == owner) {
            return false;
        }
        if let Some(row) = self.servers.remove(id) {
            Self::cancel(row.attempt.as_ref());
        }
        true
    }

    pub(super) fn begin(
        &mut self,
        id: &str,
        access: &PluginAccess,
        explicit: bool,
    ) -> Option<(Arc<Attempt>, bool)> {
        if self.server_enabled.get(id) == Some(&false) {
            return None;
        }
        let row = self.servers.get_mut(id)?;
        if !access.allows(row.owner.scope())
            || (!explicit && (row.stopped || !row.config.auto_start))
        {
            return None;
        }
        if let Some(attempt) = &row.attempt {
            return (!attempt.cancelled.is_cancelled()).then(|| (attempt.clone(), false));
        }
        if explicit {
            row.stopped = false;
        }
        self.next_generation = self.next_generation.checked_add(1)?;
        let attempt = Arc::new(Attempt {
            generation: self.next_generation,
            dedicated: row.dedicated,
            cancelled: CancellationToken::new(),
            transport: Mutex::new(()),
            live: OnceCell::new(),
            catalog_changed: Notify::new(),
            result: watch::Sender::new(None),
            scope_token: row.scope_token,
            owner_token: row.owner_token,
        });
        row.attempt = Some(attempt.clone());
        Some((attempt, true))
    }

    pub(super) fn matches(&self, id: &str, attempt: &Arc<Attempt>) -> bool {
        self.servers
            .get(id)
            .and_then(|row| row.attempt.as_ref())
            .is_some_and(|current| {
                Arc::ptr_eq(current, attempt) && !current.cancelled.is_cancelled()
            })
    }

    pub(super) fn stop(&mut self, id: &str) -> Option<Arc<Attempt>> {
        let row = self.servers.get_mut(id)?;
        row.stopped = true;
        self.cancel_current(id)
    }

    pub(super) fn cancel_current(&self, id: &str) -> Option<Arc<Attempt>> {
        let attempt = self.servers.get(id)?.attempt.clone();
        Self::cancel(attempt.as_ref());
        attempt
    }

    pub(super) fn cancel_all(&self) {
        for row in self.servers.values() {
            Self::cancel(row.attempt.as_ref());
        }
    }

    /// Complete retirement without releasing a newer connection's slot.
    pub(super) fn forget(&mut self, id: &str, attempt: &Arc<Attempt>) {
        if let Some(row) = self.servers.get_mut(id).filter(|row| {
            row.attempt
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, attempt))
        }) {
            Self::cancel(row.attempt.take().as_ref());
        }
    }

    fn cancel(attempt: Option<&Arc<Attempt>>) {
        if let Some(attempt) = attempt {
            attempt.cancelled.cancel();
            if let Some(live) = attempt.live.get() {
                live.binding.catalog.retire();
            }
        }
    }
}

impl Definition {
    pub(super) fn attempt(&self) -> Option<Arc<Attempt>> {
        self.attempt.clone()
    }

    pub(super) fn live_binding(&self, access: &PluginAccess) -> Option<&McpBinding> {
        let attempt = self
            .attempt
            .as_ref()
            .filter(|attempt| !attempt.cancelled.is_cancelled())?;
        let binding = &attempt.live.get()?.binding;
        binding.allows(access).then_some(binding)
    }

    pub(super) fn eligible(&self, access: &PluginAccess) -> bool {
        !self.stopped && self.config.auto_start && access.allows(self.owner.scope())
    }

    pub(super) fn scope(&self) -> &ScopeKey {
        self.owner.scope()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::extension::visibility::VisibilityCtx;

    fn server(auto_start: bool) -> McpManagerConfig {
        McpManagerConfig::stdio("fixture", "Fixture", "echo").with_auto_start(auto_start)
    }

    #[test]
    fn coalesces_demand_and_fences_stopped_generations() {
        let mut definitions = Definitions::default();
        definitions
            .insert(server(true), DefinitionOwner::Persisted)
            .unwrap();
        let access = PluginAccess::global();
        let (first, created) = definitions.begin("fixture", &access, false).unwrap();
        assert!(created);
        let (same, created) = definitions.begin("fixture", &access, false).unwrap();
        assert!(!created && Arc::ptr_eq(&first, &same));
        definitions.stop("fixture").unwrap();
        assert!(first.cancelled.is_cancelled());
        assert!(!definitions.matches("fixture", &first));
        assert!(definitions.begin("fixture", &access, true).is_none());
        assert!(definitions.begin("fixture", &access, false).is_none());
        definitions.forget("fixture", &first);
        let (second, _) = definitions.begin("fixture", &access, true).unwrap();
        assert_ne!(first.key(1, "fixture"), second.key(1, "fixture"));
    }

    #[test]
    fn mcp_server_admission_distinguishes_durable_disable_from_auto_start() {
        let mut definitions = Definitions::default();
        definitions
            .insert(server(false), DefinitionOwner::Persisted)
            .unwrap();
        let access = PluginAccess::global();
        assert!(definitions.begin("fixture", &access, false).is_none());
        let (active, _) = definitions.begin("fixture", &access, true).unwrap();

        definitions.apply_server_activation(&[("fixture".into(), false)].into());
        assert!(active.cancelled.is_cancelled());
        assert!(!definitions.matches("fixture", &active));
        assert!(definitions.begin("fixture", &access, true).is_none());
        definitions.forget("fixture", &active);

        definitions.apply_server_activation(&Default::default());
        assert!(definitions.begin("fixture", &access, false).is_none());
        let (reopened, _) = definitions.begin("fixture", &access, true).unwrap();
        assert_ne!(active.key(1, "fixture"), reopened.key(1, "fixture"));
    }

    #[test]
    fn denies_cross_scope_and_rejects_stale_owner_removal() {
        let mut definitions = Definitions::default();
        let scope = ScopeKey::project(Path::new("mcp-fixture-project"));
        let old = DefinitionOwner::Transient {
            scope: scope.clone(),
            token: Uuid::new_v4(),
        };
        let new = DefinitionOwner::Transient {
            scope: scope.clone(),
            token: Uuid::new_v4(),
        };
        definitions.insert(server(false), old.clone()).unwrap();
        assert!(definitions.insert(server(false), new.clone()).is_err());
        assert!(definitions
            .begin("fixture", &PluginAccess::global(), true)
            .is_none());
        assert!(definitions.remove("fixture", &old));
        definitions.insert(server(false), new).unwrap();
        assert!(!definitions.remove("fixture", &old));
        let ScopeKey::Project(root) = scope else {
            unreachable!()
        };
        let access = PluginAccess::Scoped(VisibilityCtx {
            project_root: Some(root),
        });
        assert!(definitions.begin("fixture", &access, false).is_none());
        assert!(definitions.begin("fixture", &access, true).is_some());
    }
}
