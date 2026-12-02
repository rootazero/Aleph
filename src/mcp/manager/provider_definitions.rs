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

use super::{
    provider_binding::McpBinding, provider_credentials::OAuthGrant,
    provider_inline::InlineMcpOwner, McpManagerConfig, McpTransportType,
};

pub(super) struct LiveBinding {
    pub(super) binding: McpBinding,
    pub(super) oauth: Option<OAuthGrant>,
    pub(super) sampling: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DefinitionOwner {
    Persisted,
    Transient {
        scope: ScopeKey,
        token: Uuid,
    },
    // The only mint is a test fixture until a real parent-run grant exists.
    #[cfg_attr(not(test), allow(dead_code))]
    Inline(InlineMcpOwner),
}

impl DefinitionOwner {
    pub(super) fn public_scope(&self) -> Option<&ScopeKey> {
        match self {
            Self::Persisted => Some(&ScopeKey::Global),
            Self::Transient { scope, .. } => Some(scope),
            Self::Inline(_) => None,
        }
    }

    pub(super) fn allows(&self, access: &PluginAccess) -> bool {
        match self {
            Self::Inline(owner) => matches!(access, PluginAccess::Scoped(_)) && owner.is_current(),
            _ => self
                .public_scope()
                .is_some_and(|scope| access.allows(scope)),
        }
    }

    pub(super) fn is_revoked(&self) -> bool {
        matches!(self, Self::Inline(owner) if owner.is_revoked())
    }

    fn connection_cancellation(&self) -> CancellationToken {
        match self {
            Self::Inline(owner) => owner.connection_cancellation(),
            _ => CancellationToken::new(),
        }
    }

    pub(super) async fn wait_revoked(&self) {
        match self {
            Self::Inline(owner) => owner.wait_revoked().await,
            _ => std::future::pending().await,
        }
    }

    pub(super) fn can_read_catalog(&self) -> bool {
        match self {
            Self::Inline(owner) => owner.is_current(),
            _ => true,
        }
    }

    pub(super) fn matches_lookup(&self, owner: Option<&Self>) -> bool {
        owner.map_or_else(|| self.public_scope().is_some(), |owner| owner == self)
    }
}

/// A definition can be known and visible without having any active connection.
pub(super) struct Definition {
    pub(super) config: McpManagerConfig,
    pub(super) owner: DefinitionOwner,
    stopped: bool,
    attempt: Option<Arc<Attempt>>,
    scope_token: Uuid,
    owner_token: Uuid,
}

/// The stop fence is synchronous. Transport start/cleanup serialize only for
/// this server, so a slow handshake cannot block unrelated definitions.
pub(super) struct Attempt {
    generation: u64,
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
}

impl Definitions {
    pub(super) fn get(&self, id: &str) -> Option<&Definition> {
        self.servers.get(id)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &Definition> {
        self.servers.values()
    }

    /// A persisted edit may replace a persisted row. Replacing a plugin's row
    /// requires the token returned for that exact registration.
    pub(super) fn insert(
        &mut self,
        config: McpManagerConfig,
        owner: DefinitionOwner,
    ) -> Result<(), &'static str> {
        if matches!(&owner, DefinitionOwner::Inline(_))
            && config.transport != McpTransportType::Stdio
        {
            return Err("Inline MCP admission requires stdio transport");
        }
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
        let row = self.servers.get_mut(id)?;
        if !row.owner.allows(access) || (!explicit && (row.stopped || !row.config.auto_start)) {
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
            cancelled: row.owner.connection_cancellation(),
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
            .filter(|row| !row.owner.is_revoked())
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

    pub(super) fn eligible(&self, access: &PluginAccess) -> bool {
        !self.stopped
            && self.config.auto_start
            && self
                .owner
                .public_scope()
                .is_some_and(|scope| access.allows(scope))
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
