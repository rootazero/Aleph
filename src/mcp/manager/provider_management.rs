//! Definition CRUD and passive observer views for the Core MCP manager.

use std::time::Duration;

use aleph_mcp_provider_ipc::{CatalogSnapshot, ConnectionStatus};
use tokio::time::{timeout_at, Instant};
use uuid::Uuid;

use super::{
    provider_definitions::{Definition, DefinitionOwner},
    provider_manager::ProviderManager,
    types::{HealthStatus, ServerHealth},
    McpManagerConfig, McpManagerEvent, McpServerInfo, McpServerStatusDetail,
};
use crate::{
    extension::{plugin_target::PluginAccess, visibility::ScopeKey},
    sync_primitives::Arc,
    thinker::prompt_layer::McpServerInstruction,
};

pub(crate) struct PersistedDefinitions<'a> {
    manager: &'a ProviderManager,
    _guard: tokio::sync::RwLockWriteGuard<'a, ()>,
}

impl PersistedDefinitions<'_> {
    pub(crate) fn contains(&self, id: &str) -> bool {
        self.manager.definitions().get(id).is_some()
    }

    pub(crate) async fn save(&self, config: McpManagerConfig) -> Result<(), String> {
        let manager = self.manager;
        let id = &config.id;
        let replacing = {
            let definitions = manager.definitions();
            match definitions.get(id) {
                Some(row) if row.owner != DefinitionOwner::Persisted => {
                    return Err("MCP server ID is owned by a transient definition".into());
                }
                Some(_) => true,
                None => false,
            }
        };
        manager.retire_definition(id)?;
        let mut stored = manager.config.lock().await;
        let mut candidate = stored.clone();
        candidate.upsert_server(config.clone());
        candidate
            .save(&manager.config_path)
            .await
            .map_err(|error| error.to_string())?;
        *stored = candidate;
        drop(stored);

        // Failed persistence must not tear down the current connection. Once
        // the definition is durable, a cleanup error cannot undo the edit.
        if replacing {
            if let Err(error) = manager.stop_server_locked(id).await {
                tracing::warn!(server_id = %id, %error, "Failed to retire replaced MCP connection");
            }
        }
        let event = McpManagerEvent::ServerAdded {
            server_id: id.clone(),
            server_name: config.name.clone(),
        };
        // All definition writers acquire the same mutation lock, so ownership
        // still agrees with the check above after persistence and cleanup.
        manager
            .definitions()
            .insert(config, DefinitionOwner::Persisted)
            .expect("persisted MCP definition ownership checked under mutation lock");
        let _ = manager.events.send(event);
        Ok(())
    }
}

impl ProviderManager {
    // The mutation lock orders installation, retirement and persistence. Failed writes
    // keep the ordinary connection, but cannot restore its previous delegation.
    fn retire_definition(&self, id: &str) -> Result<(), String> {
        let mut guard = self
            .definition_guards
            .lock()
            .map_err(|_| "MCP definition guard poisoned")?;
        if let Some(retire) = guard.get(id) {
            retire()?;
            guard.remove(id);
        }
        Ok(())
    }

    pub(super) async fn lock_persisted_definitions(&self) -> PersistedDefinitions<'_> {
        PersistedDefinitions {
            manager: self,
            _guard: self.mutation.write().await,
        }
    }

    pub(super) async fn save_definition(&self, config: McpManagerConfig) -> Result<(), String> {
        config.validate()?;
        self.lock_persisted_definitions().await.save(config).await
    }

    pub(super) async fn remove_definition(&self, id: &str) -> Result<(), String> {
        let _mutation = self.mutation.write().await;
        let owner = DefinitionOwner::Persisted;
        let mut stored = self.config.lock().await;
        let mut candidate = stored.clone();
        if candidate.remove_server(id).is_none() {
            return Err("MCP persisted server not found".into());
        }
        self.retire_definition(id)?;
        candidate
            .save(&self.config_path)
            .await
            .map_err(|error| error.to_string())?;
        *stored = candidate;
        drop(stored);
        self.remove_locked(id, &owner).await?;
        crate::tools::usage::forget_mcp(id);
        Ok(())
    }

    pub(super) async fn add_transient(
        &self,
        config: McpManagerConfig,
        scope: ScopeKey,
    ) -> Result<Uuid, String> {
        config.validate()?;
        let _mutation = self.mutation.write().await;
        let token = Uuid::new_v4();
        let event = McpManagerEvent::ServerAdded {
            server_id: config.id.clone(),
            server_name: config.name.clone(),
        };
        self.definitions()
            .insert(config, DefinitionOwner::Transient { scope, token })?;
        let _ = self.events.send(event);
        Ok(token)
    }

    pub(super) async fn remove_transient(
        &self,
        id: &str,
        scope: ScopeKey,
        token: Uuid,
    ) -> Result<(), String> {
        let _mutation = self.mutation.write().await;
        self.remove_locked(id, &DefinitionOwner::Transient { scope, token })
            .await
    }

    async fn remove_locked(&self, id: &str, owner: &DefinitionOwner) -> Result<(), String> {
        let name = {
            let definitions = self.definitions();
            let Some(row) = definitions.get(id).filter(|row| &row.owner == owner) else {
                return Ok(());
            };
            row.config.name.clone()
        };
        self.stop_server_locked(id).await?;
        self.definitions().remove(id, owner);
        let _ = self.events.send(McpManagerEvent::ServerRemoved {
            server_id: id.into(),
            server_name: name,
        });
        Ok(())
    }

    pub(super) async fn start_server(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let attempt = {
            let _mutation = self.mutation.write().await;
            self.start(id, &PluginAccess::LocalOperator, true)
                .ok_or("MCP server is unavailable")?
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        timeout_at(deadline, attempt.wait())
            .await
            .map_err(|_| "MCP server start timed out")??;
        if self.binding(id).is_none() {
            return Err("MCP server did not become ready".into());
        }
        Ok(())
    }

    pub(super) async fn stop_server(&self, id: &str) -> Result<(), String> {
        let _mutation = self.mutation.write().await;
        self.stop_server_locked(id).await
    }

    async fn stop_server_locked(&self, id: &str) -> Result<(), String> {
        let attempt = {
            let mut definitions = self.definitions();
            if definitions.get(id).is_none() {
                return Err("MCP server is unavailable".into());
            }
            definitions.stop(id)
        };
        if let Some(attempt) = attempt {
            self.disconnect(id, &attempt).await?;
        }
        Ok(())
    }

    pub(super) fn list_servers(&self) -> Vec<McpServerInfo> {
        self.settings_servers(None)
            .into_iter()
            .map(|(info, _)| info)
            .collect()
    }

    pub(super) fn settings_servers(
        &self,
        access: Option<&PluginAccess>,
    ) -> Vec<(McpServerInfo, ScopeKey)> {
        let mut rows: Vec<_> = self
            .definitions()
            .iter()
            .filter(|row| access.is_none_or(|access| access.allows(row.scope())))
            .map(|row| {
                let (health, catalog) = status(row);
                let info = McpServerInfo {
                    id: row.config.id.clone(),
                    name: row.config.name.clone(),
                    transport: row.config.transport,
                    tool_count: catalog.as_ref().map_or(0, |c| c.tools.len()),
                    resource_count: catalog.as_ref().map_or(0, |c| c.resources.len()),
                    resource_template_count: catalog
                        .as_ref()
                        .map_or(0, |c| c.resource_templates.len()),
                    prompt_count: catalog.as_ref().map_or(0, |c| c.prompts.len()),
                    health: health.status,
                };
                (info, row.scope().clone())
            })
            .collect();
        rows.sort_by(|(left, _), (right, _)| left.id.cmp(&right.id));
        rows
    }

    pub(super) fn status(&self, id: &str) -> Option<McpServerStatusDetail> {
        let definitions = self.definitions();
        let row = definitions.get(id)?;
        let (health, catalog) = status(row);
        Some(McpServerStatusDetail {
            id: row.config.id.clone(),
            name: row.config.name.clone(),
            transport: row.config.transport,
            tools: catalog.as_ref().map_or_else(Vec::new, |c| c.tools.clone()),
            resources: catalog
                .as_ref()
                .map_or_else(Vec::new, |c| c.resources.clone()),
            prompts: catalog
                .as_ref()
                .map_or_else(Vec::new, |c| c.prompts.clone()),
            config: row.config.clone(),
            health,
        })
    }

    pub(super) fn instructions(&self, access: &PluginAccess) -> Vec<McpServerInstruction> {
        let mut writers: Vec<_> = self
            .definitions()
            .iter()
            .filter(|row| access.allows(row.scope()))
            .filter_map(|row| {
                let attempt = row.attempt()?;
                let binding = &attempt.live.get()?.binding;
                if binding.is_retired() {
                    return None;
                }
                let instructions = binding.catalog.ready()?.instructions.clone()?;
                (!instructions.trim().is_empty()).then(|| {
                    (
                        row.config.id.clone(),
                        McpServerInstruction {
                            server_name: row.config.name.clone(),
                            instructions,
                        },
                    )
                })
            })
            .collect();
        writers.sort_by(|(left, _), (right, _)| left.cmp(right));
        writers
            .into_iter()
            .map(|(_, instruction)| instruction)
            .collect()
    }
}

fn status(row: &Definition) -> (ServerHealth, Option<Arc<CatalogSnapshot>>) {
    let mut health = ServerHealth::default();
    let Some(attempt) = row
        .attempt()
        .filter(|attempt| !attempt.cancelled.is_cancelled())
    else {
        return (health, None);
    };
    let Some(live) = attempt.live.get() else {
        health.status = HealthStatus::Restarting { attempt: 1 };
        return (health, None);
    };
    if live.binding.is_retired() {
        return (health, None);
    }
    let catalog = live.binding.catalog.ready();
    if catalog.is_some() {
        health.status = HealthStatus::Healthy;
    } else if let Some(snapshot) = live.binding.catalog.snapshot() {
        match &snapshot.status {
            ConnectionStatus::NeedsLogin => {
                health.status = HealthStatus::Unhealthy;
                health.last_error = Some("MCP OAuth login is required".into());
            }
            ConnectionStatus::Failed { failure } => {
                health.status = HealthStatus::Unhealthy;
                health.last_error = Some(failure.to_string());
            }
            ConnectionStatus::Connecting | ConnectionStatus::Ready => {
                health.status = HealthStatus::Restarting { attempt: 1 };
            }
            ConnectionStatus::Disconnected => {}
        }
    }
    (health, catalog)
}
