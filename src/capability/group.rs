//! Composition of source-owned Terminal and Memory lifecycles.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::capability::provider::ProviderState;
use crate::capability::tool_adapters::TerminalCapabilitySource;
use crate::config::{Config, GroupId, GroupMember};
use crate::error::{AlephError, Result};
use crate::gateway::event_bus::GatewayEventBus;
use crate::gateway::events::GatewayEventFrame;
use crate::memory::runtime::{MemoryRuntime, MemoryState};

mod tool;
pub use tool::register_tool;

pub const TOOL_NAME: &str = "capability_group";
pub const TOPIC: &str = "capability.group.changed";
const MEMBERS: [GroupMember; 2] = [GroupMember::Terminal, GroupMember::Memory];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TerminalRefresh {
    None,
    Pending,
    Explicit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupRevision {
    #[schemars(with = "String")]
    incarnation: uuid::Uuid,
    sequence: u64,
}

#[derive(Debug, Serialize)]
pub struct GroupView {
    id: GroupId,
    enabled: bool,
    revision: GroupRevision,
    members: Vec<MemberView>,
}

impl GroupView {
    pub(crate) fn capability_setting(
        &self,
    ) -> aleph_protocol::capability_settings::CapabilitySetting {
        use aleph_protocol::capability_settings::CapabilitySetting;

        let error = self
            .members
            .iter()
            .find_map(|member| match &member.outcome {
                Some(MemberOutcome::Failed { error }) => Some(error.clone()),
                _ => None,
            });
        let pending = self
            .members
            .iter()
            .any(|member| matches!(member.outcome, Some(MemberOutcome::Pending)));
        let runtime_state = if error.is_some() {
            "failed"
        } else if pending {
            "pending"
        } else if self.enabled {
            "enabled"
        } else {
            "disabled"
        };
        CapabilitySetting {
            id: format!("group:{}", self.id),
            kind: "group".into(),
            category: "capability groups".into(),
            label: self.id.to_string(),
            origin: "Aleph".into(),
            scope: None,
            aliases: Vec::new(),
            configured_enabled: self.enabled,
            effective_enabled: self.enabled && error.is_none() && !pending,
            runtime_state: runtime_state.into(),
            blocked_reason: error,
            editable: true,
            revision: self.revision.capability_setting_revision(),
            description: None,
            param_hint: None,
            group: None,
            members: self
                .members
                .iter()
                .map(MemberView::capability_setting)
                .collect(),
        }
    }
}

impl GroupRevision {
    fn capability_setting_revision(&self) -> String {
        format!("{}:{}", self.incarnation, self.sequence)
    }
}

#[derive(Debug, Serialize)]
struct MemberView {
    id: GroupMember,
    native_enabled: bool,
    effective_enabled: bool,
    state: ObservedState,
    outcome: Option<MemberOutcome>,
}

impl MemberView {
    fn capability_setting(&self) -> aleph_protocol::capability_settings::CapabilityGroupMember {
        use aleph_protocol::capability_settings::CapabilityGroupMember;

        let (provider, status) = match self.state {
            ObservedState::Terminal(state) => ("terminal", Some(state.as_str())),
            ObservedState::Memory(state) => ("memory", Some(state.as_str())),
            ObservedState::Unavailable => ("unavailable", None),
        };
        let (outcome, error) = match &self.outcome {
            Some(MemberOutcome::Pending) => (Some("pending"), None),
            Some(MemberOutcome::Applied) => (Some("applied"), None),
            Some(MemberOutcome::Failed { error }) => (Some("failed"), Some(error.clone())),
            None => (None, None),
        };
        CapabilityGroupMember {
            id: self.id.as_str().into(),
            native_enabled: self.native_enabled,
            effective_enabled: self.effective_enabled,
            provider: provider.into(),
            status: status.map(str::to_owned),
            outcome: outcome.map(str::to_owned),
            error,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(tag = "provider", content = "status", rename_all = "snake_case")]
pub enum ObservedState {
    Terminal(ProviderState),
    Memory(MemoryState),
    Unavailable,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum MemberOutcome {
    Pending,
    Applied,
    Failed { error: String },
}

struct MemberEffect {
    sequence: u64,
    stopping: bool,
    outcome: MemberOutcome,
}

#[derive(Default)]
struct State {
    closing: bool,
    sequence: u64,
    revisions: BTreeMap<GroupId, u64>,
    effects: BTreeMap<GroupMember, MemberEffect>,
}

pub struct GroupRuntime {
    config: Arc<RwLock<Config>>,
    terminal: Arc<TerminalCapabilitySource>,
    memory: Arc<MemoryRuntime>,
    bus: Arc<GatewayEventBus>,
    incarnation: uuid::Uuid,
    state: Mutex<State>,
    tasks: TaskTracker,
    close_observers: CancellationToken,
}

impl GroupRuntime {
    pub fn new(
        config: Arc<RwLock<Config>>,
        terminal: Arc<TerminalCapabilitySource>,
        memory: Arc<MemoryRuntime>,
        bus: Arc<GatewayEventBus>,
    ) -> Arc<Self> {
        let runtime = Arc::new(Self {
            config,
            terminal,
            memory,
            bus,
            incarnation: uuid::Uuid::new_v4(),
            state: Mutex::new(State::default()),
            tasks: TaskTracker::new(),
            close_observers: CancellationToken::new(),
        });
        runtime.observe_memory();
        runtime
    }

    fn observe_memory(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let close = self.close_observers.clone();
        let mut receiver = self.memory.subscribe_status();
        self.tasks.spawn(async move {
            loop {
                tokio::select! {
                    _ = close.cancelled() => break,
                    result = receiver.changed() => {
                        if result.is_err() {
                            break;
                        }
                    }
                }
                let Some(runtime) = weak.upgrade() else { break };
                let config = runtime.config.read().await;
                runtime.notify_member(&config, GroupMember::Memory);
            }
        });
    }

    pub async fn start_memory_at_boot(&self) -> Result<()> {
        let config = self.config.read().await;
        if !config.effective_memory_enabled() {
            return Ok(());
        }
        let grouped = assignment(&config, GroupMember::Memory).is_some();
        let receipt = self.memory.submit_start();
        drop(config);
        let result = receipt.wait().await;
        if !grouped {
            return result.map(|_| ());
        }
        let outcome = match result {
            Ok(_) => MemberOutcome::Applied,
            Err(error) => {
                tracing::warn!(%error, "Grouped Memory startup failed");
                MemberOutcome::Failed {
                    error: error.to_string(),
                }
            }
        };
        self.state().effects.insert(
            GroupMember::Memory,
            MemberEffect {
                sequence: 0,
                stopping: false,
                outcome,
            },
        );
        Ok(())
    }

    pub fn observe_terminal(self: &Arc<Self>) {
        if let Some((terminal, _)) = self.terminal.native_provider_generation() {
            self.observe(GroupMember::Terminal, terminal.subscribe_changes());
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn observe(
        self: &Arc<Self>,
        member: GroupMember,
        mut receiver: tokio::sync::broadcast::Receiver<
            crate::capability::provider::ProviderTransition,
        >,
    ) {
        let weak = Arc::downgrade(self);
        let close = self.close_observers.clone();
        self.tasks.spawn(async move {
            loop {
                tokio::select! {
                    _ = close.cancelled() => break,
                    result = receiver.recv() => {
                        if matches!(result, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                            break;
                        }
                    }
                }
                let Some(runtime) = weak.upgrade() else { break };
                let config = runtime.config.read().await;
                runtime.notify_member(&config, member);
            }
        });
    }

    pub async fn close_admission(&self) {
        let _config = self.config.write().await;
        self.state().closing = true;
        self.close_observers.cancel();
        self.tasks.close();
    }

    pub async fn wait_closed(&self) {
        self.tasks.wait().await;
    }

    pub async fn views(&self) -> Vec<GroupView> {
        let config = self.config.read().await;
        self.views_in(&config)
    }

    pub(crate) fn views_in(&self, config: &Config) -> Vec<GroupView> {
        let state = self.state();
        config
            .capability_groups
            .iter()
            .map(|(id, definition)| GroupView {
                id: id.clone(),
                enabled: definition.enabled,
                revision: self.revision(&state, id),
                members: definition
                    .members
                    .iter()
                    .map(|&member| MemberView {
                        id: member,
                        native_enabled: native_enabled(config, member),
                        effective_enabled: effective_enabled(config, member),
                        state: self.observed(member),
                        outcome: state
                            .effects
                            .get(&member)
                            .map(|effect| effect.outcome.clone()),
                    })
                    .collect(),
            })
            .collect()
    }

    pub(crate) fn require_revision(&self, id: &GroupId, revision: &GroupRevision) -> Result<()> {
        if &self.revision(&self.state(), id) != revision {
            return Err(AlephError::invalid_config(format!(
                "Capability group {id} changed; read its current revision and retry"
            )));
        }
        Ok(())
    }

    pub(crate) fn setting_revision(&self, id: &GroupId) -> String {
        self.revision(&self.state(), id)
            .capability_setting_revision()
    }

    fn revision(&self, state: &State, id: &GroupId) -> GroupRevision {
        GroupRevision {
            incarnation: self.incarnation,
            sequence: state.revisions.get(id).copied().unwrap_or(0),
        }
    }

    /// Call with the canonical configuration write guard held, before saving.
    pub(crate) fn preflight(&self, before: &Config, after: &Config) -> Result<()> {
        let state = self.state();
        if state.closing {
            return Err(AlephError::invalid_config(
                "Capability group management is closing",
            ));
        }
        after.validate_capability_groups()?;
        for member in MEMBERS {
            let old_group = assignment(before, member);
            let new_group = assignment(after, member);
            if old_group.is_none() && new_group.is_none() {
                continue;
            }
            let previous_enabled = effective_enabled(before, member);
            let next_enabled = effective_enabled(after, member);
            let settled = self.stopped(&state, member);
            if old_group.is_some() && old_group != new_group {
                if previous_enabled || !settled {
                    return Err(AlephError::invalid_config(format!(
                        "Stop {member} in its current capability group and wait for confirmed cleanup before changing membership"
                    )));
                }
                if new_group.is_none() && native_enabled(after, member) {
                    return Err(AlephError::invalid_config(format!(
                        "Disable the native {member} setting before detaching it from its capability group"
                    )));
                }
            }
            if !previous_enabled && next_enabled && !settled {
                return Err(AlephError::invalid_config(format!(
                    "Cleanup for {member} is unsettled; retry the stop before enabling it"
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn terminal_settings_landed(
        &self,
        terminal: &crate::config::types::policies::TerminalConfig,
    ) -> bool {
        let state = self.state();
        !state
            .effects
            .get(&GroupMember::Terminal)
            .is_some_and(|effect| !matches!(effect.outcome, MemberOutcome::Applied))
            && self.terminal.native_lifecycle_snapshot().is_some()
            && !self.terminal.terminal_config_pending(terminal)
    }

    fn stopped(&self, state: &State, member: GroupMember) -> bool {
        if state.effects.get(&member).is_some_and(|effect| {
            effect.stopping && !matches!(effect.outcome, MemberOutcome::Applied)
        }) {
            return false;
        }
        match member {
            GroupMember::Terminal => {
                self.terminal
                    .native_lifecycle_snapshot()
                    .is_some_and(|snapshot| {
                        snapshot.state == ProviderState::Disabled
                            && !snapshot.enabled
                            && !matches!(
                                snapshot.cleanup,
                                Some(crate::gateway::pty::provider::CleanupEvidence::Unconfirmed(
                                    _
                                ))
                            )
                    })
            }
            GroupMember::Memory => self.memory.status().state == MemoryState::Off,
        }
    }

    fn observed(&self, member: GroupMember) -> ObservedState {
        match member {
            GroupMember::Terminal => self
                .terminal
                .native_lifecycle_snapshot()
                .map_or(ObservedState::Unavailable, |snapshot| {
                    ObservedState::Terminal(snapshot.state)
                }),
            GroupMember::Memory => ObservedState::Memory(self.memory.status().state),
        }
    }

    /// After saving and before releasing the configuration write guard, submit
    /// native intents synchronously. Waiting happens on service-owned tasks.
    pub(crate) fn commit(
        self: &Arc<Self>,
        before: &Config,
        after: &Config,
        retry: Option<&GroupId>,
        terminal_refresh: TerminalRefresh,
    ) {
        let mut state = self.state();
        let mut changed: Vec<_> = before
            .capability_groups
            .keys()
            .filter(|id| before.capability_groups.get(*id) != after.capability_groups.get(*id))
            .chain(
                after
                    .capability_groups
                    .keys()
                    .filter(|id| !before.capability_groups.contains_key(*id)),
            )
            .cloned()
            .collect();
        let terminal = after.effective_terminal();
        let old_terminal = before.effective_terminal();
        for member in MEMBERS {
            let old_group = assignment(before, member);
            let new_group = assignment(after, member);
            let Some(id) = new_group.or(old_group) else {
                continue;
            };
            let enabled = effective_enabled(after, member);
            let native_change = native_enabled(before, member) != native_enabled(after, member);
            let terminal_change = member == GroupMember::Terminal && old_terminal != terminal;
            let terminal_intent_change = member == GroupMember::Terminal
                && crate::config::patcher::terminal_intent_changed(&old_terminal, &terminal);
            let failed = state
                .effects
                .get(&member)
                .is_some_and(|effect| matches!(effect.outcome, MemberOutcome::Failed { .. }));
            let unsettled = match member {
                GroupMember::Terminal => self.terminal.terminal_config_pending(&terminal),
                GroupMember::Memory => match (enabled, self.memory.status().state) {
                    (true, MemoryState::Off | MemoryState::Failed) => true,
                    (false, MemoryState::Draining | MemoryState::Failed) => true,
                    _ => false,
                },
            };
            let pending = state
                .effects
                .get(&member)
                .is_some_and(|effect| matches!(effect.outcome, MemberOutcome::Pending));
            let refresh_terminal =
                member == GroupMember::Terminal && terminal_refresh != TerminalRefresh::None;
            let explicit_terminal =
                refresh_terminal && terminal_refresh == TerminalRefresh::Explicit && enabled;
            let retry_requested = retry == Some(id) || refresh_terminal;
            let retry_effect =
                retry_requested && !pending && (failed || unsettled || explicit_terminal);
            let enrollment_requires_effect = old_group.is_none()
                && new_group.is_some()
                && match member {
                    GroupMember::Terminal => unsettled,
                    GroupMember::Memory => match self.memory.status().state {
                        MemoryState::Running | MemoryState::Starting => !enabled,
                        MemoryState::Off => enabled,
                        MemoryState::Failed => true,
                        MemoryState::Draining => !enabled,
                    },
                };
            if native_change || terminal_change || retry_effect {
                changed.push(id.clone());
            }
            if old_group != new_group {
                state.effects.remove(&member);
            }
            if effective_enabled(before, member) == enabled
                && !terminal_intent_change
                && !retry_effect
                && !enrollment_requires_effect
            {
                if terminal_change {
                    self.terminal
                        .update_idle_timeout(terminal.idle_timeout_seconds);
                }
                continue;
            }
            state.sequence = state
                .sequence
                .checked_add(1)
                .expect("group sequence exhausted");
            let sequence = state.sequence;
            state.effects.insert(
                member,
                MemberEffect {
                    sequence,
                    stopping: !enabled,
                    outcome: MemberOutcome::Pending,
                },
            );
            match member {
                GroupMember::Terminal => {
                    let receipt = self
                        .terminal
                        .submit_terminal_config(&terminal, explicit_terminal);
                    self.settle(member, sequence, async move {
                        match receipt.map_err(|err| err.to_string())? {
                            Some(receipt) => receipt.wait().await.map_err(|err| err.to_string()),
                            None => Ok(()),
                        }
                    });
                }
                GroupMember::Memory if enabled => {
                    if retry_effect && self.memory.status().state == MemoryState::Failed {
                        self.retry_failed_memory_start(sequence);
                    } else {
                        let receipt = self.memory.submit_start();
                        self.settle(member, sequence, async move {
                            receipt
                                .wait()
                                .await
                                .map(|_| ())
                                .map_err(|err| err.to_string())
                        });
                    }
                }
                GroupMember::Memory => {
                    let receipt = self.memory.submit_stop();
                    self.settle(member, sequence, async move {
                        receipt
                            .wait_for_cleanup()
                            .await
                            .map_err(|err| err.to_string())
                    });
                }
            }
        }
        changed.sort();
        changed.dedup();
        for id in changed {
            state.sequence = state
                .sequence
                .checked_add(1)
                .expect("group sequence exhausted");
            let sequence = state.sequence;
            if after.capability_groups.contains_key(&id) {
                state.revisions.insert(id.clone(), sequence);
            } else {
                state.revisions.remove(&id);
            }
            self.publish(
                id,
                GroupRevision {
                    incarnation: self.incarnation,
                    sequence,
                },
                None,
            );
        }
    }

    fn retry_failed_memory_start(self: &Arc<Self>, sequence: u64) {
        let cleanup = self.memory.submit_stop();
        let runtime = self.clone();
        self.settle(GroupMember::Memory, sequence, async move {
            cleanup
                .wait_for_cleanup()
                .await
                .map_err(|err| err.to_string())?;
            let start = {
                let config = runtime.config.read().await;
                let state = runtime.state();
                if state.closing
                    || !config.effective_memory_enabled()
                    || state
                        .effects
                        .get(&GroupMember::Memory)
                        .is_none_or(|effect| effect.sequence != sequence)
                {
                    return Err("Memory start was superseded".into());
                }
                runtime.memory.submit_start()
            };
            start
                .wait()
                .await
                .map(|_| ())
                .map_err(|err| err.to_string())
        });
    }

    fn settle(
        self: &Arc<Self>,
        member: GroupMember,
        sequence: u64,
        receipt: impl Future<Output = std::result::Result<(), String>> + Send + 'static,
    ) {
        let runtime = self.clone();
        self.tasks.spawn(async move {
            let outcome = match receipt.await {
                Ok(()) => MemberOutcome::Applied,
                Err(error) => MemberOutcome::Failed { error },
            };
            let config = runtime.config.read().await;
            {
                let mut state = runtime.state();
                let Some(effect) = state
                    .effects
                    .get_mut(&member)
                    .filter(|effect| effect.sequence == sequence)
                else {
                    return;
                };
                effect.outcome = outcome;
            }
            runtime.notify_member(&config, member);
        });
    }

    fn notify_member(&self, config: &Config, member: GroupMember) {
        if let Some(id) = assignment(config, member) {
            let revision = self.revision(&self.state(), id);
            self.publish(id.clone(), revision, Some(member));
        }
    }

    fn publish(&self, id: GroupId, revision: GroupRevision, member: Option<GroupMember>) {
        let state = member.map(|member| self.observed(member));
        let _ = self
            .bus
            .publish_frame(&GatewayEventFrame::CapabilityGroupChanged {
                id,
                revision,
                member,
                state,
            });
    }
}

impl Drop for GroupRuntime {
    fn drop(&mut self) {
        self.close_observers.cancel();
    }
}

pub(crate) fn assignment(config: &Config, member: GroupMember) -> Option<&GroupId> {
    config.group_for_member(member).map(|(id, _)| id)
}

fn native_enabled(config: &Config, member: GroupMember) -> bool {
    match member {
        GroupMember::Terminal => config.policies.terminal.enabled,
        GroupMember::Memory => config.memory.enabled,
    }
}

fn effective_enabled(config: &Config, member: GroupMember) -> bool {
    native_enabled(config, member) && config.group_enabled_for_member(member)
}

#[cfg(test)]
pub(crate) fn provider_group_fixture() -> aleph_protocol::capability_settings::CapabilitySetting {
    GroupView {
        id: GroupId::new("group_chat").unwrap(),
        enabled: true,
        revision: GroupRevision {
            incarnation: uuid::Uuid::nil(),
            sequence: 1,
        },
        members: Vec::new(),
    }
    .capability_setting()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(members: Vec<MemberView>) -> GroupView {
        GroupView {
            id: GroupId::new("core").unwrap(),
            enabled: true,
            revision: GroupRevision {
                incarnation: uuid::Uuid::nil(),
                sequence: 3,
            },
            members,
        }
    }

    fn member(
        id: GroupMember,
        native_enabled: bool,
        effective_enabled: bool,
        state: ObservedState,
        outcome: Option<MemberOutcome>,
    ) -> MemberView {
        MemberView {
            id,
            native_enabled,
            effective_enabled,
            state,
            outcome,
        }
    }

    #[test]
    fn group_row_projects_member_detail() {
        let row = serde_json::to_value(
            view(vec![
                member(
                    GroupMember::Terminal,
                    true,
                    true,
                    ObservedState::Terminal(ProviderState::Ready),
                    Some(MemberOutcome::Applied),
                ),
                member(
                    GroupMember::Memory,
                    true,
                    false,
                    ObservedState::Memory(MemoryState::Off),
                    Some(MemberOutcome::Failed {
                        error: "memory refused to stop".into(),
                    }),
                ),
            ])
            .capability_setting(),
        )
        .unwrap();

        let members = row["members"].as_array().expect("members array");
        assert_eq!(members.len(), 2);

        assert_eq!(members[0]["id"], "terminal");
        assert_eq!(members[0]["native_enabled"], true);
        assert_eq!(members[0]["effective_enabled"], true);
        assert_eq!(members[0]["provider"], "terminal");
        assert_eq!(members[0]["status"], "ready");
        assert_eq!(members[0]["outcome"], "applied");
        assert!(members[0].get("error").is_none());

        assert_eq!(members[1]["id"], "memory");
        assert_eq!(members[1]["native_enabled"], true);
        assert_eq!(members[1]["effective_enabled"], false);
        assert_eq!(members[1]["provider"], "memory");
        assert_eq!(members[1]["status"], "off");
        assert_eq!(members[1]["outcome"], "failed");
        assert_eq!(members[1]["error"], "memory refused to stop");
    }

    #[test]
    fn unavailable_member_reports_provider_without_status() {
        let row = serde_json::to_value(
            view(vec![member(
                GroupMember::Terminal,
                false,
                false,
                ObservedState::Unavailable,
                Some(MemberOutcome::Pending),
            )])
            .capability_setting(),
        )
        .unwrap();

        let members = row["members"].as_array().expect("members array");
        assert_eq!(members[0]["provider"], "unavailable");
        assert!(
            members[0].get("status").is_none(),
            "an unavailable member has no provider status"
        );
        assert_eq!(members[0]["outcome"], "pending");
        assert!(members[0].get("error").is_none());
    }

    #[test]
    fn member_without_recorded_outcome_omits_outcome() {
        let row = serde_json::to_value(
            view(vec![member(
                GroupMember::Memory,
                true,
                true,
                ObservedState::Memory(MemoryState::Running),
                None,
            )])
            .capability_setting(),
        )
        .unwrap();

        let members = row["members"].as_array().expect("members array");
        assert_eq!(members[0]["status"], "running");
        assert!(members[0].get("outcome").is_none());
    }
}
