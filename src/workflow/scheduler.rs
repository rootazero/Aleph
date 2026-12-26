//! Supervised, session-owned workflow scheduling. The claim precedes the
//! durable dispatch fence. Only an absent fence permits an automatic send.
#[cfg(test)]
mod dispatch_tests;
mod steps;

use super::{def::WorkflowStepDef, WorkflowManifest};
use crate::agents::{background_persistence::settled_label, background_tracker::CompletedOutcome};
use crate::config::types::policies::SessionMode;
use crate::error::{AlephError, Result};
use crate::gateway::{
    agent_instance::AgentRegistry, channel_registry::ChannelRegistry,
    execution_adapter::ExecutionAdapter, session_store::SessionStore,
    subagents::SubagentsCapability,
};
use crate::routing::session_key::SessionKey;
use crate::scope::{
    authority::{FireAuthority, FireSubject, Granted},
    ScopeId,
};
use crate::session::service::SessionService;
use crate::sync_primitives::Arc;
pub use crate::tasks::coordination::store::dispatch::DispatchRef;
use crate::tasks::coordination::{
    store::{dispatch::WorkflowRun, SqliteCoordTaskStore},
    CoordTask, CoordTaskStatus as Status, CoordTaskStore, CoordTaskUpdate, TaskScope,
};
use serde::Deserialize;
use std::{collections::HashMap, path::PathBuf, time::Duration};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
struct Snapshot {
    manifest: WorkflowManifest,
    input: String,
    #[serde(default)]
    args: HashMap<String, String>,
    ordered: bool,
    caller_role: Option<String>,
    channel_tool_permissions: Option<String>,
    workspace: Option<PathBuf>,
    inherited_mode: Option<SessionMode>,
    notification_origin: Option<(String, String)>,
    session_created_at: i64,
}

#[derive(Clone)]
struct Binding {
    key: SessionKey,
    principal: String,
    scope: String,
    role: Option<String>,
    created_at: i64,
}

impl Binding {
    async fn authorize(&self, sessions: &dyn SessionStore) -> Option<Granted> {
        self.authorize_route(sessions, None).await.ok().flatten()
    }

    async fn authorize_route(
        &self,
        sessions: &dyn SessionStore,
        route: Option<&(String, String)>,
    ) -> std::result::Result<Option<Granted>, ()> {
        let Some(session) = sessions.get_metadata(&self.key).await.map_err(|_| ())? else {
            return Ok(None);
        };
        if route.is_some_and(|expected| {
            super::session_launch::notification_origin(&session).as_ref() != Some(expected)
        }) {
            return Ok(None);
        }
        let scope = session
            .scope_id
            .clone()
            .unwrap_or_else(|| ScopeId::Personal(self.principal.clone()).render());
        if self.principal.is_empty()
            || !self.key.is_interactive()
            || session.parent_session_key.is_some()
            || self.key.to_key_string() != session.key
            || scope != self.scope
            || self.created_at != session.created_at
            || !crate::gateway::visibility::session_visible_to(&session, &self.principal)
        {
            return Ok(None);
        }
        let subject = FireSubject {
            owner: session.owner_user_id.as_deref(),
            scope: Some(&scope),
            author: Some(&self.principal),
            carried_role: self.role.as_deref(),
        };
        #[cfg(test)]
        let authority = dispatch_tests::USERS
            .try_with(|users| crate::scope::authority::resolve_with(Some(users), &subject))
            .unwrap_or_else(|_| crate::scope::authority::resolve(&subject));
        #[cfg(not(test))]
        let authority = crate::scope::authority::resolve(&subject);
        Self::resolve_authority(authority)
    }

    fn resolve_authority(authority: FireAuthority) -> std::result::Result<Option<Granted>, ()> {
        match authority {
            FireAuthority::Granted(grant) => Ok(Some(grant)),
            FireAuthority::Unknown(_) => Err(()),
            FireAuthority::Refused(_) | FireAuthority::Legacy => Ok(None),
        }
    }
}

#[derive(Clone)]
pub(crate) struct DispatchGuard {
    pub(crate) dispatch: DispatchRef,
    pub(crate) role: String,
    pub(crate) effort: Option<crate::agents::thinking::ThinkLevel>,
    store: Arc<SqliteCoordTaskStore>,
    sessions: Arc<dyn SessionStore>,
    binding: Binding,
    grant: Granted,
}

impl DispatchGuard {
    pub(crate) fn completion_signal(&self) -> impl FnOnce() + Send + 'static {
        let store = self.store.clone();
        move || store.notify_workflows()
    }

    /// A native intent may spend most of its budget waiting for a slot. Count
    /// from the persisted claim, including time spent before a Core restart.
    pub(crate) async fn check_start(
        &self,
        cancel: &CancellationToken,
        timeout: u64,
    ) -> std::result::Result<(), aleph_protocol::subagents_provider::ProviderFault> {
        use crate::tasks::coordination::{paused_from, PAUSED_FROM_IN_PROGRESS};
        use aleph_protocol::subagents_provider::ProviderFault;
        let tasks = self
            .store
            .launch_tasks(
                &self.dispatch.root,
                &self.binding.principal,
                &self.binding.scope,
                &self.dispatch.run,
            )
            .await
            .map_err(|e| ProviderFault::EffectOutcomeUnknown(e.to_string()))?;
        let task = tasks
            .into_iter()
            .find(|task| {
                task.claim_id
                    .as_ref()
                    .is_some_and(|id| id.as_str() == self.dispatch.dispatch_id)
            })
            .ok_or_else(|| ProviderFault::Denied("Workflow claim unavailable".into()))?;
        if paused_from(&task.metadata) == Some(PAUSED_FROM_IN_PROGRESS) {
            use crate::tasks::coordination::{ScheduledRunOutcome, TaskRunStatus};
            let claim =
                SqliteCoordTaskStore::workflow_claim(task).ok_or(ProviderFault::Cancelled)?;
            // StartChild is still local. Return the claim without consuming a retry.
            // The transaction parks Pending if the pause is still in effect.
            self.store
                .settle_scheduled_run(
                    &claim,
                    ScheduledRunOutcome {
                        status: TaskRunStatus::Abandoned,
                        error: Some("Workflow paused before send".into()),
                        summary: None,
                        update: CoordTaskUpdate {
                            status: Some(Status::Pending),
                            ..Default::default()
                        },
                    },
                )
                .await
                .map_err(|e| ProviderFault::EffectOutcomeUnknown(e.to_string()))?;
            return Err(ProviderFault::Cancelled);
        }
        let start = task.started_at.ok_or(ProviderFault::Cancelled)?;
        self.check()
            .await
            .map_err(ProviderFault::EffectOutcomeUnknown)?;
        if cancel.is_cancelled() {
            return Err(ProviderFault::Cancelled);
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| ProviderFault::EffectOutcomeUnknown("Workflow clock unavailable".into()))?
            .as_secs();
        if now.saturating_sub(start) >= timeout {
            return Err(ProviderFault::DeadlineExceeded);
        }
        Ok(())
    }

    pub(crate) async fn check(&self) -> std::result::Result<(), String> {
        if self
            .binding
            .authorize(self.sessions.as_ref())
            .await
            .as_ref()
            != Some(&self.grant)
            || !self
                .store
                .dispatch_current(&self.dispatch)
                .await
                .map_err(|e| e.to_string())?
        {
            return Err("Workflow permission or current attempt changed".into());
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum DispatchState {
    Unsent,
    Active,
    Settled(Outcome),
    Unknown,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Success(String),
    Failed(String),
    TimedOut,
    Cancelled,
}

struct Active {
    _recovery_slot: Option<tokio::sync::OwnedSemaphorePermit>,
    dispatch: DispatchRef,
    cancel: CancellationToken,
}

pub struct WorkflowScheduler {
    pub(crate) recovery_slots: Arc<tokio::sync::Semaphore>,
    pub(crate) resume: Option<Arc<tokio::sync::RwLock<crate::Config>>>,
    store: Arc<SqliteCoordTaskStore>,
    agents: Arc<AgentRegistry>,
    adapter: Arc<dyn ExecutionAdapter>,
    sessions: Arc<dyn SessionStore>,
    journal: Arc<dyn SessionService>,
    capability: Arc<SubagentsCapability>,
    channels: Arc<ChannelRegistry>,
    timeout: u64,
    retries: u32,
    active: Mutex<HashMap<String, Active>>,
}

impl WorkflowScheduler {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        store: Arc<SqliteCoordTaskStore>,
        agents: Arc<AgentRegistry>,
        adapter: Arc<dyn ExecutionAdapter>,
        sessions: Arc<dyn SessionStore>,
        journal: Arc<dyn SessionService>,
        capability: Arc<SubagentsCapability>,
        channels: Arc<ChannelRegistry>,
        timeout: Option<u64>,
        retries: Option<u32>,
    ) -> Self {
        let defaults = crate::teams::dispatcher::DispatcherConfig::default();
        Self {
            resume: None,
            recovery_slots: Arc::new(tokio::sync::Semaphore::new(
                crate::ResumeConfig::default().max_concurrent,
            )),
            store,
            agents,
            adapter,
            sessions,
            journal,
            capability,
            channels,
            timeout: timeout
                .filter(|v| *v > 0)
                .unwrap_or(defaults.task_timeout_secs),
            retries: retries.unwrap_or(defaults.default_max_retries),
            active: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) async fn run(self, shutdown: CancellationToken) {
        let worker = async {
            loop {
                if let Err(error) = self.tick().await {
                    tracing::warn!(%error, "Workflow scheduling failed");
                }
                tokio::select! {
                    _ = self.store.workflow_changed() => {},
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {},
                }
            }
        };
        let notifications = async {
            loop {
                if let Err(error) = self.notify_settled().await {
                    tracing::warn!(%error, "Workflow notification scan failed");
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        };
        tokio::select! { _ = shutdown.cancelled() => {}, _ = worker => {}, _ = notifications => {} }
        for (_, item) in self.active.lock().await.drain() {
            item.cancel.cancel();
        }
    }

    pub async fn tick(&self) -> Result<usize> {
        let mut active = self.active.lock().await;
        let mut stopped = Vec::new();
        for (id, item) in active.iter() {
            if !self.store.dispatch_current(&item.dispatch).await? {
                item.cancel.cancel();
                self.cancel(&item.dispatch);
                self.store
                    .dispatch_phase(&item.dispatch, "superseded")
                    .await?;
                stopped.push(id.clone());
            }
        }
        for id in stopped {
            active.remove(&id);
        }
        let mut sent = 0;
        for run in self.store.workflow_runs_due().await? {
            match self.advance(&run, &mut active).await {
                Ok(n) => sent += n,
                Err(error) => tracing::warn!(%error, run_id = %run.run, "Workflow tick skipped"),
            }
        }
        Ok(sent)
    }

    pub(crate) async fn notify_settled(&self) -> Result<()> {
        use super::clarify::{send_if, Delivery};
        use crate::gateway::channel::{ChannelId, OutboundMessage};
        for (generation, run) in self.store.workflow_notifications().await? {
            let (snapshot, binding) = match Self::decode(&run) {
                Ok(pair) => pair,
                Err(error) => {
                    tracing::warn!(%error, run_id = %run.run, "Invalid workflow notification");
                    self.store.claim_workflow_notification(generation).await?;
                    continue;
                }
            };
            let Some(route) = snapshot.notification_origin.filter(|_| !snapshot.ordered) else {
                self.store.claim_workflow_notification(generation).await?;
                continue;
            };
            let channel = ChannelId::new(&route.0);
            if self.channels.get(&channel).await.is_none() {
                self.store.defer_workflow_notification(generation).await?;
                continue;
            }
            let summary = super::settlement_summary(&snapshot.manifest.name, &run.run, &run.tasks);
            let message = OutboundMessage::text(route.1.clone(), summary);
            let delivery = send_if(&self.channels, &channel, message, async {
                match binding
                    .authorize_route(self.sessions.as_ref(), Some(&route))
                    .await
                {
                    Ok(grant) => Ok(self.store.claim_workflow_notification(generation).await?
                        && grant.is_some()),
                    Err(()) => {
                        self.store.defer_workflow_notification(generation).await?;
                        Ok(false)
                    }
                }
            })
            .await?;
            if matches!(delivery, Delivery::Unconfirmed) {
                tracing::warn!(run_id = %run.run, "Workflow terminal delivery unconfirmed");
            }
        }
        Ok(())
    }

    fn cancel(&self, dispatch: &DispatchRef) {
        self.capability
            .tracker()
            .cancel_in_scope(&dispatch.dispatch_id, Some(&dispatch.root));
    }

    pub async fn reconcile(&self, dispatch: &DispatchRef) -> Result<DispatchState> {
        let id = &dispatch.dispatch_id;
        let Some(saved) = self.store.workflow_dispatch(id).await? else {
            return Ok(DispatchState::Unsent);
        };
        if saved != *dispatch || !self.capability.ensure_initialized().await {
            return Ok(DispatchState::Unknown);
        }
        let scope = Some(dispatch.root.as_str());
        let tracker = self.capability.tracker();
        if tracker.running_meta(id, scope).is_some() {
            return Ok(DispatchState::Active);
        }
        let Some(run) = tracker.store().lookup(id, scope) else {
            return Ok(DispatchState::Unknown);
        };
        let outcome = match settled_label(&run.record) {
            // Legacy `completed` also covered capped runs and synthetic text.
            // Only a clean Workflow receipt proves the final answer is usable.
            "completed" if run.record.outcome.as_deref() == Some("workflow_completed") => {
                let result = match tracker.result_snapshot(id, scope).map(|s| s.outcome) {
                    Some(CompletedOutcome::Ok { final_text, .. }) => Some(final_text),
                    _ => {
                        crate::agents::subagent_tool::supervised_result(
                            self.journal.as_ref(),
                            &run.record.agent,
                            id,
                        )
                        .await
                    }
                };
                let Some(text) = result.filter(|s| !s.trim().is_empty()) else {
                    return Ok(DispatchState::Unknown);
                };
                Outcome::Success(text)
            }
            "failed" => Outcome::Failed(
                match tracker.result_snapshot(id, scope).map(|s| s.outcome) {
                    Some(CompletedOutcome::Err(reason)) => reason,
                    _ => format!("Subagent dispatch {id} failed"),
                },
            ),
            "timed_out" => Outcome::TimedOut,
            "cancelled" => Outcome::Cancelled,
            _ => return Ok(DispatchState::Unknown),
        };
        Ok(DispatchState::Settled(outcome))
    }

    fn decode(run: &WorkflowRun) -> Result<(Snapshot, Binding)> {
        let snapshot: Snapshot = serde_json::from_str(&run.snapshot)
            .map_err(|e| AlephError::invalid_input(format!("Invalid workflow snapshot: {e}")))?;
        let key = SessionKey::from_key_string(&run.root)
            .ok_or_else(|| AlephError::invalid_input("Invalid workflow root"))?;
        let binding = Binding {
            key,
            principal: run.principal.clone(),
            scope: run.scope.clone(),
            role: snapshot.caller_role.clone(),
            created_at: snapshot.session_created_at,
        };
        Ok((snapshot, binding))
    }

    async fn advance(
        &self,
        run: &WorkflowRun,
        active: &mut HashMap<String, Active>,
    ) -> Result<usize> {
        let (snapshot, binding) = Self::decode(run)?;
        let def = snapshot.manifest.to_def();
        if snapshot.ordered {
            def.validate_ordered()?
        } else {
            def.validate()?
        }
        let grant = binding.authorize(self.sessions.as_ref()).await;
        let mut tasks = HashMap::new();
        for task in &run.tasks {
            if let TaskScope::Workflow {
                root,
                run: id,
                step,
            } = &task.scope
            {
                if root == &run.root && id == &run.run {
                    tasks.insert(step.as_str(), task);
                }
            }
        }
        let mut sent = 0;
        for step in &def.steps {
            let Some(&task) = tasks.get(step.id.as_str()) else {
                continue;
            };
            if !matches!(task.status, Status::Pending | Status::InProgress) {
                continue;
            }
            let Some(grant) = &grant else {
                if let Some(claim) = SqliteCoordTaskStore::workflow_claim(task.clone()) {
                    let reference = self.store.dispatch_ref(&claim).await?;
                    self.cancel(&reference);
                    self.pause(
                        &claim,
                        &reference,
                        "Workflow authority unavailable or withdrawn",
                        self.store
                            .workflow_dispatch(&reference.dispatch_id)
                            .await?
                            .is_some(),
                    )
                    .await?;
                } else {
                    self.store
                        .update_task_if_current(
                            task,
                            CoordTaskUpdate {
                                status: Some(Status::Paused),
                                result: Some("Workflow authority unavailable or withdrawn".into()),
                                ..Default::default()
                            },
                        )
                        .await?;
                }
                continue;
            };
            sent += self
                .step(task, step, &tasks, &snapshot, &binding, grant, active)
                .await?;
        }
        Ok(sent)
    }
}
