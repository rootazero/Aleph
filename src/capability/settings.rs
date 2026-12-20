//! Durable activation settings projected from the owning Core subsystems.

use std::sync::Arc;

use aleph_protocol::capability_settings::{
    CapabilitySetting, CapabilitySettingOutcome, CapabilitySettingReceipt, SetCapabilitySetting,
};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::capability::provider::ProviderState;
use crate::config::capability_groups::GroupMember;
use crate::config::live_apply::{self, TERMINAL_TARGET};
use crate::config::patcher::{ConditionalPatchError, ConfigPatcher, PatchRequest, PatchResult};
use crate::gateway::channel::{ChannelId, ChannelInfo, ChannelStatus};
use crate::gateway::event_bus::GatewayEventBus;
use crate::{config::GroupId, error::AlephError, ChannelInstanceConfig, Config};

use crate::config::reload_impact::ReloadImpact;
use crate::gateway::network_access::{
    CONFIG_PATH as GATEWAY_NETWORK_PATH, LABEL as GATEWAY_NETWORK_LABEL,
    SETTING_ID as GATEWAY_NETWORK_ID,
};
use crate::memory::runtime::MemoryState;

const TERMINAL_ID: &str = "terminal:native";
const TERMINAL_ENABLE_PATH: &str = "policies.terminal.enabled";

struct NativeSetting {
    id: &'static str,
    kind: &'static str,
    category: &'static str,
    label: &'static str,
    path: &'static str,
    enabled: fn(&Config) -> bool,
}

const NATIVE: &[NativeSetting] = &[
    NativeSetting {
        id: GATEWAY_NETWORK_ID,
        kind: "resource",
        category: "network",
        label: GATEWAY_NETWORK_LABEL,
        path: GATEWAY_NETWORK_PATH,
        enabled: |config| config.gateway.network_enabled.unwrap_or(false),
    },
    NativeSetting {
        id: "memory:native",
        kind: "memory",
        category: "memory",
        label: "Memory and Nebula",
        path: "memory.enabled",
        enabled: |config| config.memory.enabled,
    },
    NativeSetting {
        id: "sandbox:native",
        kind: "sandbox",
        category: "execution",
        label: "Sandbox",
        path: "sandbox.enabled",
        enabled: |config| config.sandbox.enabled,
    },
    NativeSetting {
        id: "browser:native",
        kind: "browser",
        category: "execution",
        label: "Browser",
        path: "policies.browser.enabled",
        enabled: |config| config.policies.browser.enabled,
    },
    NativeSetting {
        id: "computer-use:native",
        kind: "computer-use",
        category: "execution",
        label: "Computer Use",
        path: "policies.computer_use.enabled",
        enabled: |config| config.policies.computer_use.enabled,
    },
    NativeSetting {
        id: "a2a:native",
        kind: "a2a",
        category: "protocols",
        label: "A2A",
        path: "a2a.enabled",
        enabled: |config| config.a2a.enabled,
    },
    NativeSetting {
        id: "acp:native",
        kind: "acp",
        category: "protocols",
        label: "ACP",
        path: "acp.enabled",
        enabled: |config| config.acp.enabled,
    },
    NativeSetting {
        id: "tasks:native",
        kind: "tasks",
        category: "execution",
        label: "Tasks",
        path: live_apply::TASKS_TARGET,
        enabled: |config| config.execution.tasks_enabled,
    },
    NativeSetting {
        id: "group_chat:native",
        kind: "group_chat",
        category: "execution",
        label: "Group",
        path: live_apply::GROUP_CHAT_TARGET,
        enabled: |config| config.execution.group_chat_enabled,
    },
    NativeSetting {
        id: "teams:native",
        kind: "teams",
        category: "execution",
        label: "Teams",
        path: live_apply::TEAMS_TARGET,
        enabled: |config| config.execution.teams_enabled,
    },
    NativeSetting {
        id: "swarm:native",
        kind: "swarm",
        category: "execution",
        label: "Swarm",
        path: live_apply::SWARM_TARGET,
        enabled: |config| config.execution.swarm_enabled,
    },
    NativeSetting {
        id: "workflow:native",
        kind: "workflow",
        category: "execution",
        label: "Workflow",
        path: live_apply::WORKFLOW_TARGET,
        enabled: |config| config.execution.workflow_enabled,
    },
    NativeSetting {
        id: "subagents:native",
        kind: "subagents",
        category: "execution",
        label: "Subagents",
        path: live_apply::SUBAGENTS_TARGET,
        enabled: |config| config.execution.subagents_enabled,
    },
    NativeSetting {
        id: "voice:native",
        kind: "voice",
        category: "voice",
        label: "Voice",
        path: live_apply::VOICE_ENABLE_TARGET,
        enabled: |config| config.voice_local.enabled,
    },
];

impl NativeSetting {
    fn revision(&self, config: &Config, configured: bool) -> String {
        if self.id == GATEWAY_NETWORK_ID && config.gateway.network_enabled.is_none() {
            return revision("gateway:network:inherited", configured);
        }
        revision(self.id, configured)
    }

    fn project(&self, patcher: &ConfigPatcher, config: &Config) -> CapabilitySetting {
        let mut configured = (self.enabled)(config);
        let mut blocked_reason = None;
        let (effective, state) = match self.kind {
            "resource" => patcher
                .gateway_network()
                .map_or((false, "unavailable"), |access| {
                    configured = access.configured_enabled(config.gateway.network_enabled);
                    let (effective, state, reason) = access.project(config.gateway.network_enabled);
                    blocked_reason = reason;
                    (effective, state)
                }),
            "memory" => {
                if configured && !config.effective_memory_enabled() {
                    blocked_reason = group_block(config, GroupMember::Memory);
                }
                patcher
                    .memory_setting_status()
                    .map_or((false, "unavailable"), |status| {
                        if blocked_reason.is_none() {
                            blocked_reason = status.first_error;
                        }
                        let state = match status.state {
                            MemoryState::Off => "disabled",
                            MemoryState::Starting => "starting",
                            MemoryState::Running => "ready",
                            MemoryState::Draining => "stopping",
                            MemoryState::Failed => "failed",
                        };
                        (
                            status.state == MemoryState::Running && blocked_reason.is_none(),
                            state,
                        )
                    })
            }
            "sandbox" => {
                patcher
                    .sandbox_setting_status()
                    .map_or((false, "unavailable"), |status| {
                        blocked_reason = status.last_error.or(status.residual);
                        (status.selected_enabled, provider_state(Some(status.state)))
                    })
            }
            "browser" => {
                patcher
                    .browser_setting_snapshot()
                    .map_or((false, "unavailable"), |snapshot| {
                        blocked_reason = snapshot.detail;
                        (snapshot.enabled, provider_state(Some(snapshot.state)))
                    })
            }
            "computer-use" => {
                live_apply::computer_use_status().map_or((false, "unavailable"), |status| {
                    blocked_reason = status.residual.map(|residual| residual.to_string());
                    let state = if blocked_reason.is_some() {
                        "failed"
                    } else if status.ready {
                        "ready"
                    } else if status.intent.enabled {
                        "cold"
                    } else {
                        "disabled"
                    };
                    (status.intent.enabled, state)
                })
            }
            "a2a" => restart_state(configured, patcher.a2a_mounted()),
            "acp" => restart_state(configured, patcher.acp_mounted()),
            "tasks" | "group_chat" | "teams" | "workflow" | "swarm" => {
                if let Some(reason) = patcher.collaboration_stop_error(self.kind) {
                    blocked_reason = Some(reason);
                    (false, "stopping")
                } else {
                    match patcher.collaboration_enabled(self.kind) {
                        Some(true) => (true, "enabled"),
                        Some(false) => (false, "disabled"),
                        None => {
                            blocked_reason = Some("No active operation handler".into());
                            (false, "unavailable")
                        }
                    }
                }
            }
            "subagents" => match patcher.subagents_setting_enabled() {
                Some(true) => {
                    let worker = patcher.subagents_worker_state();
                    if worker == Some(ProviderState::Failed) {
                        blocked_reason = Some("Subagents worker unavailable".into());
                    }
                    (true, provider_state(worker))
                }
                Some(false) => (false, "disabled"),
                None => (false, "unavailable"),
            },
            "voice" => live_apply::voice_provider().map_or((false, "unavailable"), |provider| {
                let status = provider.status();
                (status.enabled, provider_state(Some(status.state)))
            }),
            _ => unreachable!("native capability owner has an observation path"),
        };
        CapabilitySetting {
            id: self.id.into(),
            kind: self.kind.into(),
            category: self.category.into(),
            label: self.label.into(),
            origin: "Aleph".into(),
            scope: None,
            aliases: if self.id == GATEWAY_NETWORK_ID {
                vec!["aleph/gateway/network".into()]
            } else {
                Vec::new()
            },
            configured_enabled: configured,
            effective_enabled: effective,
            runtime_state: state.into(),
            blocked_reason,
            editable: self.id != GATEWAY_NETWORK_ID || patcher.gateway_network().is_some(),
            revision: self.revision(config, configured),
            description: None,
            param_hint: None,
            group: None,
            members: Vec::new(),
        }
    }
}

fn restart_state(configured: bool, mounted: bool) -> (bool, &'static str) {
    let state = if configured != mounted {
        "restart_required"
    } else if mounted {
        "ready"
    } else {
        "disabled"
    };
    (mounted, state)
}

fn provider_state(state: Option<ProviderState>) -> &'static str {
    state.map_or("unavailable", ProviderState::as_str)
}

fn group_block(config: &Config, member: GroupMember) -> Option<String> {
    config
        .group_for_member(member)
        .map(|(id, _)| format!("Disabled by capability group {id}"))
}

pub(crate) enum SettingError {
    Unknown,
    Conflict,
    Save(AlephError),
}

pub(crate) async fn list(patcher: &ConfigPatcher) -> Vec<CapabilitySetting> {
    let registry = patcher.settings_channels();
    let channel_info = match registry {
        Some(registry) => registry.list().await,
        None => Vec::new(),
    };
    let builtins = match patcher.settings_catalog() {
        Some(catalog) => catalog.list_builtin_tools().await,
        None => Vec::new(),
    };
    let access = crate::gateway::handlers::plugins::current_plugin_access();
    let plugins = match crate::extension::try_extension_manager() {
        Some(manager)
            if !matches!(
                access,
                crate::extension::plugin_target::PluginAccess::Denied
            ) =>
        {
            if let Err(error) = manager.ensure_discovered().await {
                tracing::warn!(%error, "could not discover plugin settings");
            }
            manager.capability_setting_plugins(&access).await
        }
        _ => Vec::new(),
    };
    let skills = match crate::skill::provider::current() {
        Some(provider)
            if !matches!(
                access,
                crate::extension::plugin_target::PluginAccess::Denied
            ) =>
        {
            skill_management(&provider, &access)
                .activation_entries()
                .await
                .unwrap_or_default()
        }
        _ => Vec::new(),
    };
    let mut skill_items = Vec::with_capacity(skills.len());
    for (skill, enabled) in &skills {
        skill_items.push(skill_setting(skill, *enabled).await);
    }
    let config = patcher.config_for_settings().await;
    let mut items = vec![terminal_setting(patcher, &config).0];
    items.extend(
        NATIVE
            .iter()
            .filter(|target| target.id != GATEWAY_NETWORK_ID || patcher.gateway_network().is_some())
            .map(|target| target.project(patcher, &config)),
    );
    items.extend(builtins.iter().map(|tool| builtin_setting(&config, tool)));
    items.extend(
        plugins
            .iter()
            .filter_map(|(plugin, enabled)| plugin_setting(plugin, *enabled)),
    );
    items.extend(skill_items);
    if let Some(manager) = patcher.settings_mcp_manager() {
        let access = crate::gateway::handlers::plugins::current_plugin_access();
        items.extend(
            manager
                .settings_servers(&access)
                .into_iter()
                .map(|(server, scope)| mcp_setting(&config, &server, &scope)),
        );
    }
    let mut channels = config.resolved_channels();
    channels.sort_unstable_by(|left, right| left.id.cmp(&right.id));
    for channel in channels {
        let live = channel_info
            .iter()
            .find(|entry| entry.id.as_str() == channel.id);
        items.push(channel_setting(&channel, live));
    }
    if let Some(runtime) = patcher.group_runtime() {
        items.extend(
            runtime
                .views_in(&config)
                .iter()
                .map(|view| view.capability_setting()),
        );
    }
    items
}

pub(crate) async fn set(
    patcher: &ConfigPatcher,
    event_bus: &GatewayEventBus,
    edit: SetCapabilitySetting,
) -> Result<CapabilitySettingReceipt, SettingError> {
    if let Some(id) = edit.id.strip_prefix("group:") {
        return set_group(patcher, event_bus, &edit, id).await;
    }
    if let Some(id) = edit.id.strip_prefix("channel:") {
        return set_channel(patcher, event_bus, &edit, id).await;
    }
    if let Some(id) = edit.id.strip_prefix("mcp:") {
        return set_mcp_server(patcher, event_bus, &edit, id).await;
    }
    if let Some(id) = edit.id.strip_prefix("skill:") {
        return set_skill(&edit, id).await;
    }
    if let Some(selector) = edit.id.strip_prefix("plugin:") {
        return set_plugin(&edit, selector).await;
    }
    if edit.id.starts_with("builtin:") {
        return set_builtin(patcher, event_bus, &edit).await;
    }
    let native = NATIVE.iter().find(|target| target.id == edit.id);
    let (path, configured): (&str, fn(&Config) -> bool) = if let Some(target) = native {
        (target.path, target.enabled)
    } else if edit.id == TERMINAL_ID {
        (TERMINAL_ENABLE_PATH, |config| {
            config.policies.terminal.enabled
        })
    } else {
        return Err(SettingError::Unknown);
    };
    if edit.id == GATEWAY_NETWORK_ID && patcher.gateway_network().is_none() {
        return Err(SettingError::Unknown);
    }
    let check = |config: &Config| {
        Some(if let Some(target) = native {
            let desired = if target.id == GATEWAY_NETWORK_ID {
                patcher
                    .gateway_network()?
                    .configured_enabled(config.gateway.network_enabled)
            } else {
                configured(config)
            };
            target.revision(config, desired)
        } else {
            revision(&edit.id, configured(config))
        })
    };
    let result = apply(patcher, event_bus, &edit, path, json!(edit.enabled), check).await?;
    if edit.id == GATEWAY_NETWORK_ID {
        patcher
            .gateway_network()
            .ok_or(SettingError::Unknown)?
            .wait_for_intent(edit.enabled)
            .await;
    }
    let config = patcher.config_for_settings().await;
    if let Some(target) = native {
        let item = target.project(patcher, &config);
        let changed = !result.diff.is_empty();
        if target.id == GATEWAY_NETWORK_ID {
            let (outcome, message) = match item.runtime_state.as_str() {
                "restart_required" => (CapabilitySettingOutcome::RestartRequired, None),
                "retryable_error" => (
                    CapabilitySettingOutcome::ApplyFailed,
                    item.blocked_reason.clone(),
                ),
                _ if item.configured_enabled != item.effective_enabled
                    && item.blocked_reason.is_some() =>
                {
                    (
                        CapabilitySettingOutcome::RestartRequired,
                        item.blocked_reason.clone(),
                    )
                }
                _ if item.configured_enabled != item.effective_enabled => (
                    CapabilitySettingOutcome::ApplyFailed,
                    Some(
                        "Network intent was saved and the listener has not confirmed it yet".into(),
                    ),
                ),
                _ if changed || edit.enabled => (CapabilitySettingOutcome::Applied, None),
                _ => (CapabilitySettingOutcome::Unchanged, None),
            };
            return Ok(CapabilitySettingReceipt {
                item,
                outcome,
                message,
            });
        }
        let applied =
            live_apply::classify_verified(path, &result.live_applied) == ReloadImpact::Live;
        let (outcome, message) = match (changed, ReloadImpact::classify(path), applied) {
            (_, _, true) => (CapabilitySettingOutcome::Applied, None),
            (false, _, false) if item.runtime_state == "restart_required" => {
                (CapabilitySettingOutcome::RestartRequired, None)
            }
            (false, ReloadImpact::Live, false) if !result.warnings.is_empty() => (
                CapabilitySettingOutcome::ApplyFailed,
                result.warnings.first().cloned(),
            ),
            (false, _, false) => (CapabilitySettingOutcome::Unchanged, None),
            (true, ReloadImpact::Live, false) => (
                CapabilitySettingOutcome::ApplyFailed,
                Some(result.warnings.first().cloned().unwrap_or_else(|| {
                    format!(
                        "{} was saved, but the runtime did not confirm application",
                        target.label
                    )
                })),
            ),
            (true, _, false) => (CapabilitySettingOutcome::RestartRequired, None),
        };
        return Ok(CapabilitySettingReceipt {
            item,
            outcome,
            message,
        });
    }
    let (item, pending) = terminal_setting(patcher, &config);
    let landed = result.live_applied.contains(&TERMINAL_TARGET);
    let (outcome, message) = if !landed && pending {
        (
            CapabilitySettingOutcome::ApplyFailed,
            Some("Terminal policy was saved, but the runtime did not apply it".into()),
        )
    } else if landed || !result.diff.is_empty() {
        (CapabilitySettingOutcome::Applied, None)
    } else {
        (CapabilitySettingOutcome::Unchanged, None)
    };
    Ok(CapabilitySettingReceipt {
        item,
        outcome,
        message,
    })
}

fn skill_management<'a>(
    provider: &'a Arc<crate::skill::provider::SkillsProvider>,
    access: &crate::extension::plugin_target::PluginAccess,
) -> crate::skill::management::Management<'a> {
    crate::skill::management::Management::scoped(
        provider,
        crate::skill::provider::SkillContext::authorized(access.project_root(), None, None),
    )
}

fn skill_revision(entry: &crate::skill::provider::SkillEntry, enabled: bool) -> String {
    let ticket = &entry.summary.ticket;
    revision(
        &format!(
            "skill:{}\0{}\0{}",
            entry.summary.metadata.id,
            ticket.root_id,
            hex::encode(ticket.digest)
        ),
        enabled,
    )
}

async fn skill_setting(
    entry: &crate::skill::provider::SkillEntry,
    enabled: bool,
) -> CapabilitySetting {
    let metadata = &entry.summary.metadata;
    let effective_enabled = enabled && crate::skill::provider::is_enabled(metadata).await;
    CapabilitySetting {
        id: format!("skill:{}", metadata.id),
        kind: "skill".into(),
        category: "skills".into(),
        label: metadata.name.clone(),
        origin: metadata.source.to_string(),
        scope: Some(entry.summary.ticket.root_id.clone()),
        aliases: metadata
            .is_user_invocable()
            .then(|| vec![format!("/{}", metadata.id)])
            .unwrap_or_default(),
        configured_enabled: enabled,
        effective_enabled,
        runtime_state: if effective_enabled {
            "available"
        } else {
            "disabled"
        }
        .into(),
        blocked_reason: (enabled && !effective_enabled)
            .then(|| "Disabled by the skill's scope".into()),
        editable: true,
        revision: skill_revision(entry, enabled),
        description: None,
        param_hint: None,
        group: None,
        members: Vec::new(),
    }
}

async fn set_skill(
    edit: &SetCapabilitySetting,
    id: &str,
) -> Result<CapabilitySettingReceipt, SettingError> {
    use crate::skill::management::ManagementError;

    let provider = crate::skill::provider::current().ok_or(SettingError::Unknown)?;
    let access = crate::gateway::handlers::plugins::current_plugin_access();
    if matches!(
        access,
        crate::extension::plugin_target::PluginAccess::Denied
    ) {
        return Err(SettingError::Unknown);
    }
    let (entry, changed) = skill_management(&provider, &access)
        .set_activation(id, edit.enabled, |entry, old| {
            skill_revision(entry, old) == edit.revision
        })
        .await
        .map_err(|error| match error {
            ManagementError::Missing(_) => SettingError::Unknown,
            ManagementError::ActivationConflict => SettingError::Conflict,
            error => SettingError::Save(AlephError::invalid_config(error.to_string())),
        })?;
    Ok(CapabilitySettingReceipt {
        item: skill_setting(&entry, edit.enabled).await,
        outcome: if changed {
            CapabilitySettingOutcome::Applied
        } else {
            CapabilitySettingOutcome::Unchanged
        },
        message: None,
    })
}

fn plugin_setting(
    plugin: &crate::extension::PluginInfo,
    enabled: bool,
) -> Option<CapabilitySetting> {
    let selector = plugin.selector.as_deref()?;
    let id = format!("plugin:{selector}");
    let identity = format!("{id}\0{}\0{}", plugin.origin, plugin.path);
    Some(CapabilitySetting {
        revision: revision(&identity, enabled),
        id,
        kind: "plugin".into(),
        category: "plugins".into(),
        label: plugin.name.clone(),
        origin: plugin.origin.clone(),
        scope: plugin.scope_kind.clone(),
        aliases: Vec::new(),
        configured_enabled: enabled,
        effective_enabled: enabled && plugin.enabled,
        runtime_state: plugin.status.clone(),
        blocked_reason: plugin.error.clone(),
        editable: true,
        description: None,
        param_hint: None,
        group: None,
        members: Vec::new(),
    })
}

async fn set_plugin(
    edit: &SetCapabilitySetting,
    selector: &str,
) -> Result<CapabilitySettingReceipt, SettingError> {
    use crate::extension::plugin_state::PluginRuntimeOutcome;
    use crate::extension::plugin_target::{PluginTarget, PluginTargetError};

    let manager = crate::extension::try_extension_manager().ok_or(SettingError::Unknown)?;
    let access = crate::gateway::handlers::plugins::current_plugin_access();
    manager
        .ensure_discovered()
        .await
        .map_err(|error| SettingError::Save(AlephError::invalid_config(error.to_string())))?;
    let check = |plugin: &crate::extension::PluginInfo, enabled| {
        plugin_setting(plugin, enabled).is_some_and(|item| item.revision == edit.revision)
    };
    let result = manager
        .set_plugin_target_enabled_guarded(
            &PluginTarget::Exact(selector.into()),
            &access,
            edit.enabled,
            true,
            Some(&check),
        )
        .await
        .map_err(|error| match error {
            PluginTargetError::ActivationConflict => SettingError::Conflict,
            _ => SettingError::Unknown,
        })?;
    let (outcome, message) = match result {
        Ok(control)
            if !control.preference_changed
                && control.runtime_outcome == PluginRuntimeOutcome::NoChange =>
        {
            (CapabilitySettingOutcome::Unchanged, None)
        }
        Ok(_) => (CapabilitySettingOutcome::Applied, None),
        Err(error) if error.outcome.persisted => (
            CapabilitySettingOutcome::ApplyFailed,
            error.outcome.error.clone(),
        ),
        Err(error) => {
            return Err(SettingError::Save(AlephError::invalid_config(
                error.to_string(),
            )));
        }
    };
    let item = manager
        .capability_setting_plugins(&access)
        .await
        .into_iter()
        .filter_map(|(plugin, enabled)| plugin_setting(&plugin, enabled))
        .find(|item| item.id == edit.id)
        .ok_or(SettingError::Conflict)?;
    Ok(CapabilitySettingReceipt {
        item,
        outcome,
        message,
    })
}

fn builtin_setting(config: &Config, tool: &crate::tool_metadata::UnifiedTool) -> CapabilitySetting {
    let enabled = config.commands.builtin_is_enabled(&tool.id);
    let available = config
        .execution
        .collaboration_tool_enabled(&tool.name, None)
        .unwrap_or(true);
    let mut aliases = vec![format!("/{}", tool.name)];
    aliases.extend(tool.aliases.iter().map(|alias| format!("/{alias}")));
    CapabilitySetting {
        id: tool.id.clone(),
        kind: "builtin".into(),
        category: "built-in commands".into(),
        label: tool.name.clone(),
        origin: "Aleph".into(),
        scope: None,
        aliases,
        configured_enabled: enabled,
        effective_enabled: enabled && available,
        runtime_state: if enabled && available {
            "enabled"
        } else {
            "disabled"
        }
        .into(),
        blocked_reason: (enabled && !available)
            .then(|| "Required collaboration capability is disabled".into()),
        editable: !crate::config::CommandsConfig::is_recovery(&tool.id),
        revision: revision(&tool.id, enabled),
        description: Some(tool.description.clone()),
        param_hint: tool.param_hint.clone(),
        group: crate::tool_metadata::namespace::tool_namespace(&tool.name).map(str::to_owned),
        members: Vec::new(),
    }
}

async fn set_builtin(
    patcher: &ConfigPatcher,
    event_bus: &GatewayEventBus,
    edit: &SetCapabilitySetting,
) -> Result<CapabilitySettingReceipt, SettingError> {
    let catalog = patcher.settings_catalog().ok_or(SettingError::Unknown)?;
    let tool = catalog
        .list_builtin_tools()
        .await
        .into_iter()
        .find(|tool| tool.id == edit.id)
        .filter(|tool| !crate::config::CommandsConfig::is_recovery(&tool.id))
        .ok_or(SettingError::Unknown)?;
    let id = &tool.id;
    let saved = apply(
        patcher,
        event_bus,
        edit,
        "commands",
        json!({"builtin_enabled": {(id): edit.enabled}}),
        |config| Some(revision(id, config.commands.builtin_is_enabled(id))),
    )
    .await?;
    let config = patcher.config_for_settings().await;
    Ok(CapabilitySettingReceipt {
        item: builtin_setting(&config, &tool),
        outcome: if saved.diff.is_empty() {
            CapabilitySettingOutcome::Unchanged
        } else {
            CapabilitySettingOutcome::Applied
        },
        message: None,
    })
}

fn revision(id: &str, enabled: bool) -> String {
    let mut digest = Sha256::new();
    digest.update(id);
    digest.update([u8::from(enabled)]);
    hex::encode(digest.finalize())
}

async fn apply(
    patcher: &ConfigPatcher,
    event_bus: &GatewayEventBus,
    edit: &SetCapabilitySetting,
    path: &str,
    patch: serde_json::Value,
    revision_in: impl Fn(&Config) -> Option<String> + Sync,
) -> Result<PatchResult, SettingError> {
    let request = PatchRequest {
        path: path.into(),
        patch,
        health_check: false,
        dry_run: false,
    };
    let check = |config: &Config| revision_in(config).as_deref() == Some(&edit.revision);
    let result = patcher
        .apply_if_current(request, &check)
        .await
        .map_err(|error| match error {
            ConditionalPatchError::RevisionConflict => SettingError::Conflict,
            ConditionalPatchError::Patch(error) => SettingError::Save(error),
        })?;
    if !result.diff.is_empty() {
        if let Err(error) = crate::gateway::handlers::config::broadcast_config_changed(
            event_bus,
            path,
            &result.applied_sections,
        ) {
            tracing::warn!(%error, "could not publish capability setting change");
        }
    }
    Ok(result)
}

async fn set_group(
    patcher: &ConfigPatcher,
    event_bus: &GatewayEventBus,
    edit: &SetCapabilitySetting,
    id: &str,
) -> Result<CapabilitySettingReceipt, SettingError> {
    let id = GroupId::new(id).map_err(|_| SettingError::Unknown)?;
    let runtime = patcher.group_runtime().ok_or(SettingError::Unknown)?;
    if !patcher
        .config_for_settings()
        .await
        .capability_groups
        .contains_key(&id)
    {
        return Err(SettingError::Unknown);
    }
    let check = |config: &Config| {
        config
            .capability_groups
            .contains_key(&id)
            .then(|| runtime.setting_revision(&id))
    };
    let result = apply(
        patcher,
        event_bus,
        edit,
        "capability_groups",
        json!({ (id.as_str()): {"enabled": edit.enabled} }),
        check,
    )
    .await?;
    let item = runtime
        .views()
        .await
        .iter()
        .map(|view| view.capability_setting())
        .find(|item| item.id == edit.id)
        .ok_or(SettingError::Conflict)?;
    let (outcome, message) = if let Some(error) = &item.blocked_reason {
        (CapabilitySettingOutcome::ApplyFailed, Some(error.clone()))
    } else if result.diff.is_empty() {
        (CapabilitySettingOutcome::Unchanged, None)
    } else {
        let message = (item.runtime_state == "pending")
            .then(|| "Saved; member transitions are in progress".into());
        (CapabilitySettingOutcome::Applied, message)
    };
    Ok(CapabilitySettingReceipt {
        item,
        outcome,
        message,
    })
}

fn channel_setting(
    instance: &ChannelInstanceConfig,
    live: Option<&ChannelInfo>,
) -> CapabilitySetting {
    let id = format!("channel:{}", instance.id);
    let enabled = !ChannelInstanceConfig::is_explicitly_disabled(&instance.config);
    let status = live.map(|entry| entry.status);
    let state = match status {
        Some(ChannelStatus::Connected) => "connected",
        Some(ChannelStatus::Connecting) => "connecting",
        Some(ChannelStatus::Pairing) => "pairing",
        Some(ChannelStatus::Error) => "failed",
        Some(ChannelStatus::Disabled) => "disabled",
        Some(ChannelStatus::Disconnected) if enabled => "disconnected",
        _ if enabled => "cold",
        _ => "disabled",
    };
    let revision = revision(&format!("{}:{}", id, instance.channel_type), enabled);
    CapabilitySetting {
        id,
        kind: "channel".into(),
        category: "channels".into(),
        label: instance.id.clone(),
        origin: instance.channel_type.clone(),
        scope: None,
        aliases: Vec::new(),
        configured_enabled: enabled,
        effective_enabled: enabled
            && status.is_some_and(|state| match instance.channel_type.as_str() {
                "webhook" => state == ChannelStatus::Connected,
                _ => state != ChannelStatus::Disabled,
            }),
        runtime_state: state.into(),
        blocked_reason: None,
        editable: true,
        revision,
        description: None,
        param_hint: None,
        group: None,
        members: Vec::new(),
    }
}

async fn set_channel(
    patcher: &ConfigPatcher,
    event_bus: &GatewayEventBus,
    edit: &SetCapabilitySetting,
    id: &str,
) -> Result<CapabilitySettingReceipt, SettingError> {
    crate::gateway::channel_registry::confirmed_write(
        patcher.settings_channels(),
        set_channel_inner(patcher, event_bus, edit, id),
        std::result::Result::is_ok,
    )
    .await
    .map_err(|error| SettingError::Save(AlephError::config(error.message())))?
}

async fn set_channel_inner(
    patcher: &ConfigPatcher,
    event_bus: &GatewayEventBus,
    edit: &SetCapabilitySetting,
    id: &str,
) -> Result<CapabilitySettingReceipt, SettingError> {
    let channel_in = |config: &Config| {
        config
            .resolved_channels()
            .into_iter()
            .find(|channel| channel.id == id)
    };
    let initial = channel_in(&*patcher.config_for_settings().await).ok_or(SettingError::Unknown)?;
    let check = |config: &Config| {
        channel_in(config).map(|channel| channel_setting(&channel, None).revision)
    };
    let result = apply(
        patcher,
        event_bus,
        edit,
        "channels",
        json!({ (id): {"enabled": edit.enabled} }),
        check,
    )
    .await?;
    let registry = patcher.settings_channels();
    let channel_id = ChannelId::new(id);
    let status = match (&registry, result.diff.is_empty()) {
        (Some(registry), true) => registry
            .list()
            .await
            .into_iter()
            .find(|entry| entry.id == channel_id)
            .map(|entry| entry.status),
        _ => None,
    };
    let retry_needed = if edit.enabled {
        match initial.channel_type.as_str() {
            "webhook" => status != Some(ChannelStatus::Connected),
            "feishu" => matches!(
                status,
                None | Some(ChannelStatus::Disabled | ChannelStatus::Error)
            ),
            _ => matches!(status, None | Some(ChannelStatus::Disabled)),
        }
    } else {
        matches!(
            status,
            Some(ChannelStatus::Connected | ChannelStatus::Connecting | ChannelStatus::Pairing)
        )
    };
    let needs_apply = !result.diff.is_empty() || retry_needed;
    let (outcome, message) = match (&registry, needs_apply, initial.channel_type.as_str()) {
        (_, false, _) => (CapabilitySettingOutcome::Unchanged, None),
        (Some(registry), true, "webhook") => {
            match registry.reconcile_webhook_activation(&channel_id).await {
                Ok(()) => (CapabilitySettingOutcome::Applied, None),
                Err(error) => (
                    CapabilitySettingOutcome::ApplyFailed,
                    Some(error.to_string()),
                ),
            }
        }
        (Some(registry), true, "feishu") => {
            let failures = registry.refresh_feishu_providers(Some(id)).await;
            match failures
                .into_iter()
                .find(|(affected, _)| affected == &channel_id)
            {
                Some((_, error)) => (CapabilitySettingOutcome::ApplyFailed, Some(error)),
                None => (CapabilitySettingOutcome::Applied, None),
            }
        }
        (Some(registry), true, _) if !edit.enabled && registry.contains(&channel_id).await => {
            match registry.stop_channel(&channel_id).await {
                Ok(()) => (CapabilitySettingOutcome::Applied, None),
                Err(error) => (
                    CapabilitySettingOutcome::ApplyFailed,
                    Some(error.to_string()),
                ),
            }
        }
        _ => (CapabilitySettingOutcome::RestartRequired, None),
    };
    let live = match registry {
        Some(registry) => registry
            .list()
            .await
            .into_iter()
            .find(|entry| entry.id == channel_id),
        None => None,
    };
    let instance =
        channel_in(&*patcher.config_for_settings().await).ok_or(SettingError::Conflict)?;
    Ok(CapabilitySettingReceipt {
        item: channel_setting(&instance, live.as_ref()),
        outcome,
        message,
    })
}

fn mcp_setting(
    config: &Config,
    server: &crate::mcp::McpServerInfo,
    scope: &crate::extension::visibility::ScopeKey,
) -> CapabilitySetting {
    let id = format!("mcp:{}", server.id);
    let configured_enabled = config.mcp.server_enabled.get(&server.id) != Some(&false);
    let parent_enabled = config.effective_mcp_provider_policy().enabled;
    let runtime_state = if configured_enabled && parent_enabled {
        server.health.to_string()
    } else {
        "disabled".into()
    };
    let revision = revision(&id, configured_enabled);
    CapabilitySetting {
        aliases: vec![format!("/{id}")],
        id,
        kind: "mcp".into(),
        category: "mcp".into(),
        label: server.name.clone(),
        origin: "MCP".into(),
        scope: Some(scope.kind_label().into()),
        configured_enabled,
        effective_enabled: configured_enabled && parent_enabled,
        runtime_state,
        blocked_reason: (!parent_enabled).then(|| "The MCP provider is disabled".into()),
        editable: true,
        revision,
        description: None,
        param_hint: None,
        group: None,
        members: Vec::new(),
    }
}

async fn set_mcp_server(
    patcher: &ConfigPatcher,
    event_bus: &GatewayEventBus,
    edit: &SetCapabilitySetting,
    id: &str,
) -> Result<CapabilitySettingReceipt, SettingError> {
    let manager = patcher
        .settings_mcp_manager()
        .ok_or(SettingError::Unknown)?;
    let access = crate::gateway::handlers::plugins::current_plugin_access();
    let find = || {
        manager
            .settings_servers(&access)
            .into_iter()
            .find(|(row, _)| row.id == id)
    };
    if find().is_none() {
        return Err(SettingError::Unknown);
    }
    let check = |config: &Config| {
        find().map(|(server, scope)| mcp_setting(config, &server, &scope).revision)
    };
    let result = apply(
        patcher,
        event_bus,
        edit,
        "mcp.server_enabled",
        json!({ (id): edit.enabled }),
        check,
    )
    .await?;
    let (server, scope) = find().ok_or(SettingError::Conflict)?;
    let item = mcp_setting(&*patcher.config_for_settings().await, &server, &scope);
    let outcome = if result.diff.is_empty() {
        CapabilitySettingOutcome::Unchanged
    } else {
        CapabilitySettingOutcome::Applied
    };
    Ok(CapabilitySettingReceipt {
        item,
        outcome,
        message: None,
    })
}

fn terminal_setting(patcher: &ConfigPatcher, config: &Config) -> (CapabilitySetting, bool) {
    let effective = config.effective_terminal();
    let source = patcher.terminal_source();
    let snapshot = source.and_then(|source| source.native_lifecycle_snapshot());
    let effective_enabled = snapshot.as_ref().is_some_and(|value| value.enabled);
    let pending = effective.enabled != effective_enabled
        || source.is_some_and(|source| source.terminal_config_pending(&effective));
    let configured_enabled = config.policies.terminal.enabled;
    let blocked_reason = (configured_enabled && !effective.enabled)
        .then(|| group_block(config, GroupMember::Terminal))
        .flatten();
    let runtime_state = provider_state(snapshot.map(|value| value.state));
    (
        CapabilitySetting {
            id: TERMINAL_ID.into(),
            kind: "terminal".into(),
            category: "execution".into(),
            label: "Terminal".into(),
            origin: "Aleph".into(),
            scope: None,
            aliases: Vec::new(),
            configured_enabled,
            effective_enabled,
            runtime_state: runtime_state.into(),
            blocked_reason,
            editable: true,
            revision: revision(TERMINAL_ID, configured_enabled),
            description: None,
            param_hint: None,
            group: None,
            members: Vec::new(),
        },
        pending,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::backup::ConfigBackup;
    use tokio::sync::RwLock;

    #[tokio::test]
    async fn capability_settings_native_runtime_matrix() {
        let mut config = Config::default();
        for &adapter in aleph_protocol::channels::CONFIGURABLE_CHANNEL_TYPES {
            config.channels.insert(adapter.to_owned(), json!({}));
            config.channels.insert(
                format!("{adapter}.disabled"),
                json!({"type": adapter, "enabled": false}),
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let patcher = ConfigPatcher::new(
            Arc::new(RwLock::new(config)),
            dir.path().join("config.toml"),
            ConfigBackup::new(dir.path().join("backups"), 3),
        );
        let items = list(&patcher).await;
        for &adapter in aleph_protocol::channels::CONFIGURABLE_CHANNEL_TYPES {
            let default = items
                .iter()
                .find(|item| item.id == format!("channel:{adapter}"))
                .unwrap();
            assert!(
                default.configured_enabled && !default.effective_enabled,
                "{adapter}"
            );
            assert_eq!(default.runtime_state, "cold", "{adapter}");
            let disabled = items
                .iter()
                .find(|item| item.id == format!("channel:{adapter}.disabled"))
                .unwrap();
            assert!(
                !disabled.configured_enabled && !disabled.effective_enabled,
                "{adapter}"
            );
            assert_eq!(disabled.runtime_state, "disabled", "{adapter}");
            assert_eq!(disabled.origin, adapter);
        }
        for id in [
            "memory:native",
            "sandbox:native",
            "browser:native",
            "computer-use:native",
            "terminal:native",
            "a2a:native",
            "acp:native",
            "tasks:native",
            "group_chat:native",
            "teams:native",
            "workflow:native",
            "swarm:native",
            "subagents:native",
            "voice:native",
        ] {
            assert!(
                items.iter().any(|item| item.id == id && item.editable),
                "{id}"
            );
        }
    }

    fn builtin_tool(name: &str) -> crate::tool_metadata::UnifiedTool {
        crate::tool_metadata::UnifiedTool::new(
            format!("builtin:{name}"),
            name,
            "Manage scheduled jobs",
            crate::tool_metadata::ToolSource::Builtin,
        )
        .with_aliases(["jobs"])
        .with_param_hint("<action> [id]")
    }

    #[test]
    fn builtin_row_projects_description_param_hint_and_namespace() {
        let config = Config::default();
        let item = builtin_setting(&config, &builtin_tool("cron_manage"));
        let row = serde_json::to_value(&item).unwrap();

        assert_eq!(row["description"], "Manage scheduled jobs");
        assert_eq!(row["param_hint"], "<action> [id]");
        assert_eq!(row["group"], "cron");
    }

    #[test]
    fn builtin_row_without_namespace_omits_group() {
        let config = Config::default();
        let item = builtin_setting(&config, &builtin_tool("help"));
        let row = serde_json::to_value(&item).unwrap();

        assert_eq!(row["description"], "Manage scheduled jobs");
        assert!(
            row.get("group").is_none(),
            "a tool without a namespace must not carry a group"
        );
    }

    #[tokio::test]
    async fn non_builtin_rows_omit_the_new_fields() {
        let mut config = Config::default();
        config.channels.insert("discord".to_owned(), json!({}));
        let dir = tempfile::tempdir().unwrap();
        let patcher = ConfigPatcher::new(
            Arc::new(RwLock::new(config)),
            dir.path().join("config.toml"),
            ConfigBackup::new(dir.path().join("backups"), 3),
        );
        let items = list(&patcher).await;

        for item in items.iter().filter(|item| item.kind != "builtin") {
            let row = serde_json::to_value(item).unwrap();
            assert!(row.get("description").is_none(), "{}", item.id);
            assert!(row.get("param_hint").is_none(), "{}", item.id);
            assert!(row.get("group").is_none(), "{}", item.id);
            assert!(row.get("members").is_none(), "{}", item.id);
        }
    }
}
