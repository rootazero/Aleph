//! Gateway clock and delivery for durable session wakeups.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

fn loop_continuation_request(
    state: &LoopState,
    session: &SessionKey,
    prompt: String,
    grant: &crate::scope::authority::Granted,
) -> RunRequest {
    let mut policy = HashMap::new();
    if let Some(role) = &state.creator_role {
        policy.insert("caller_role".into(), role.clone());
    }
    if let Some(permissions) = &state.channel_tool_permissions {
        policy.insert(
            crate::gateway::execution_engine::CHANNEL_TOOL_PERMISSIONS_KEY.into(),
            permissions.clone(),
        );
    }
    grant.stamp(&mut policy);
    TaskMode {
        declared: None,
        inherited: state.inherited_mode,
    }
    .stamp(&mut policy);
    continuation_request(
        session,
        prompt,
        policy,
        state.execution_workspace(),
        state.telecom_origin.clone(),
    )
}

use super::wakeups::{
    authority, dispatch_wake, LoopWakeOrigin, RunSettlement, WakeIntent, WakeUsage,
};
use super::{
    control::TaskSettlementLease, task_events::TaskEvents, LoopRegistry, LoopState, LoopStatus,
};
use crate::event::{AlephEvent, GlobalBus};
use crate::gateway::agent_instance::{AgentInstance, AgentRegistry};
use crate::gateway::event_bus::GatewayEventBus;
use crate::gateway::event_emitter::{origin_fanout, EventEmitter, GatewayEventEmitter};
use crate::gateway::events::GatewayEventFrame;
use crate::gateway::execution_adapter::ExecutionAdapter;
use crate::gateway::execution_engine::{
    continuation_request, ExecutionError, RunRequest, TaskMode,
};
use crate::gateway::handoff::{desktop_key, restore_turn, AdmittedTurn, HandoffError};
use crate::gateway::session_store::SessionStore;
use crate::routing::session_key::SessionKey;
use crate::scope::authority::FireAuthority;
use crate::session::events::{now_ms, RunOutcome, SessionEvent, SessionEventRecord};
use crate::session::service::SessionService;
use crate::session::usage_fold::run_usage_totals;
use crate::sync_primitives::Arc;
use aleph_protocol::loop_wakeups::LoopKey;

const MAX_DELIVERIES: usize = 8;
const CHAT_UNAVAILABLE: &str = "Desktop chat agent changed or is unavailable. Retry after access is restored or start a new wakeup in the current chat.";

fn fold_wake_run(
    events: &[SessionEventRecord],
    wake_run_id: &str,
) -> (Option<RunSettlement>, WakeUsage) {
    let mut final_outcome = None;
    let mut usage = WakeUsage::default();
    let mut all_attempts_measured = true;
    for (start, record) in events.iter().enumerate() {
        if !matches!(&record.event, SessionEvent::RunStarted { run_id, .. } if run_id == wake_run_id)
        {
            continue;
        }
        // The engine can retry with the same ID. Each journal bracket accounts
        // for one attempt, and any subsequent opener closes an incomplete span.
        let boundary = events[start + 1..].iter().position(|record| {
            matches!(
                record.event,
                SessionEvent::RunStarted { .. } | SessionEvent::RunFinished { .. }
            )
        });
        let end = boundary.map_or(events.len(), |offset| start + 1 + offset);
        final_outcome = match events.get(end).map(|record| &record.event) {
            Some(SessionEvent::RunFinished {
                run_id, outcome, ..
            }) if run_id == wake_run_id => Some(match outcome {
                RunOutcome::Completed => RunSettlement::Completed,
                RunOutcome::Cancelled => RunSettlement::Cancelled,
                RunOutcome::Errored => RunSettlement::Failed,
                RunOutcome::Abandoned => RunSettlement::Interrupted,
            }),
            _ => None,
        };
        if let Some((_, totals)) = run_usage_totals(&events[start..end]) {
            usage.measured_tokens = usage
                .measured_tokens
                .saturating_add(totals.input)
                .saturating_add(totals.output);
            all_attempts_measured &= totals.with_usage > 0 && totals.without_usage == 0;
        }
        let last_in_span = end.min(events.len() - 1);
        all_attempts_measured &= events[start..=last_in_span]
            .windows(2)
            .all(|pair| pair[0].seq.checked_add(1) == Some(pair[1].seq));
        all_attempts_measured &=
            final_outcome.is_some_and(|result| result != RunSettlement::Interrupted);
    }
    usage.complete = final_outcome.is_some() && all_attempts_measured;
    (final_outcome, usage)
}
const CLOCK_INTERVAL: Duration = Duration::from_secs(1);

enum ActiveDispatch {
    Wake {
        session: String,
        cancel_requested: bool,
    },
    Batch(CancellationToken),
}

pub struct WakeupRuntime {
    stopping: CancellationToken,
    registry: Arc<LoopRegistry>,
    agents: Arc<AgentRegistry>,
    adapter: Arc<dyn ExecutionAdapter>,
    sessions: Arc<dyn SessionStore>,
    journal: Arc<dyn SessionService>,
    bus: Arc<GatewayEventBus>,
    tasks: Option<TaskEvents>,
    task_source_lease: Option<TaskSettlementLease>,
    subagents: Arc<crate::gateway::subagents::SubagentsCapability>,
}

impl WakeupRuntime {
    pub fn new(
        registry: Arc<LoopRegistry>,
        agents: Arc<AgentRegistry>,
        adapter: Arc<dyn ExecutionAdapter>,
        sessions: Arc<dyn SessionStore>,
        journal: Arc<dyn SessionService>,
        bus: Arc<GatewayEventBus>,
        tasks: Option<TaskEvents>,
        subagents: Arc<crate::gateway::subagents::SubagentsCapability>,
    ) -> Self {
        registry.store.bind_change_events(&bus);
        let task_source_lease = tasks.as_ref().and_then(|_| {
            let host = crate::capability::projection_host::projection_host()?;
            match TaskSettlementLease::resolve(host.facade()) {
                Ok(lease) => Some(lease),
                Err(error) => {
                    tracing::warn!(?error, "Session wakeup task source could not bind");
                    None
                }
            }
        });
        Self {
            stopping: CancellationToken::new(),
            registry,
            agents,
            adapter,
            sessions,
            journal,
            bus,
            tasks,
            task_source_lease,
            subagents,
        }
    }

    pub fn with_workflow_store(
        self,
        runtime: &crate::tasks::coordination::runtime::CoordRuntime,
        channels: Arc<crate::gateway::channel_registry::ChannelRegistry>,
        timeout: Option<u64>,
        retries: Option<u32>,
        config: Arc<tokio::sync::RwLock<crate::Config>>,
        registry: Arc<crate::memory::extensions::MemoryExtensionRegistry>,
        memory: Arc<crate::memory::runtime::MemoryRuntime>,
    ) -> Self {
        let agents = self.agents.clone();
        let adapter = self.adapter.clone();
        let sessions = self.sessions.clone();
        let journal = self.journal.clone();
        let subagents = self.subagents.clone();
        let recovery_slots = runtime.recovery_slots();
        runtime.install_session_worker(Arc::new(move |store, stop| {
            let mut scheduler = crate::workflow::scheduler::WorkflowScheduler::new(
                store.clone(),
                agents.clone(),
                adapter.clone(),
                sessions.clone(),
                journal.clone(),
                subagents.clone(),
                channels.clone(),
                timeout,
                retries,
            );
            scheduler.resume = Some(config.clone());
            if let Some(slots) = &recovery_slots {
                scheduler.recovery_slots = slots.clone();
            }
            let journal = journal.clone();
            let config = config.clone();
            let registry = registry.clone();
            let memory = memory.clone();
            Box::pin(async move {
                if let Err(error) =
                    crate::workflow::archive::WorkflowArchive::attach_session_observer(
                        &journal,
                        store.connection_handle(),
                        config,
                        registry,
                        &memory,
                    )
                    .await
                {
                    tracing::error!(%error,"Cannot recover workflow archive");
                    return;
                }
                scheduler.run(stop).await;
            })
        }));
        self
    }

    pub async fn run(self, shutdown: CancellationToken) {
        let runtime = Arc::new(self);
        if let Err(error) = runtime.recover().await {
            tracing::error!(%error, "Session wakeup recovery failed");
            return;
        }
        let mut interval = tokio::time::interval(CLOCK_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut deliveries = JoinSet::new();
        let mut in_flight = HashMap::new();
        let mut task_runs = HashMap::new();
        let mut events = GlobalBus::global().subscribe_broadcast();
        let mut run_changes = runtime.bus.subscribe_typed();
        let mut running_sessions: HashSet<String> = HashSet::new();
        let mut running_revision = 0;
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                Some(result) = deliveries.join_next_with_id(), if !deliveries.is_empty() => {
                    let id = match result {
                        Ok((id, ())) => id,
                        Err(error) => {
                            tracing::error!(%error, "Session wakeup delivery task did not return");
                            error.id()
                        }
                    };
                    if let Some(run_id) = task_runs.remove(&id) { in_flight.remove(&run_id); }
                }
                event = events.recv(), if runtime.tasks.is_some() => {
                    match event {
                        Ok(event) => match event.event {
                            AlephEvent::TeamTaskCompleted { task_id, .. }
                            | AlephEvent::TeamTaskFailed { task_id, .. }
                            | AlephEvent::TeamTaskUpdated { task_id, .. } => runtime.reconcile_tasks(Some(&task_id)).await,
                            _ => {}
                        },
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => runtime.reconcile_tasks(None).await,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                event = run_changes.recv() => {
                    if let Ok(GatewayEventFrame::RunningSetChanged { seq, running, .. }) = event {
                        if seq > running_revision {
                            let next: HashSet<_> = running.into_iter().collect();
                            for session in running_sessions.difference(&next) {
                                let result = runtime.registry.read(session).and_then(|row| {
                                    if let Some(row) = row {
                                        runtime.dispatch_due(row.state, now_ms() as u64, &mut deliveries, &mut in_flight, &mut task_runs)?;
                                    }
                                    Ok(())
                                });
                                if let Err(error) = result {
                                    tracing::warn!(%error, %session, "Session wakeup could not retry after slot release");
                                }
                            }
                            running_sessions = next;
                            running_revision = seq;
                        }
                    }
                }
                _ = interval.tick() => {
                    runtime.reconcile_tasks(None).await;
                    if let Err(error) = runtime.tick(&mut deliveries, &mut in_flight, &mut task_runs).await {
                        tracing::warn!(%error, "Session wakeup clock could not read its state");
                    }
                }
            }
        }
        runtime.stopping.cancel();
        for (run_id, dispatch) in &in_flight {
            match dispatch {
                ActiveDispatch::Wake { .. } => {
                    let _ = runtime.adapter.cancel(run_id).await;
                }
                ActiveDispatch::Batch(token) => token.cancel(),
            }
        }
        if tokio::time::timeout(Duration::from_secs(5), async {
            while deliveries.join_next().await.is_some() {}
        })
        .await
        .is_err()
        {
            deliveries.shutdown().await;
        }
    }

    async fn recover(&self) -> crate::error::Result<()> {
        let now = now_ms() as u64;
        for row in self.registry.list_rows()? {
            let state = row.state;
            if let Some(wake) = state
                .wakeup
                .as_ref()
                .filter(|wake| wake.admitted_at_ms.is_some())
            {
                let (outcome, usage) = self.journal_settlement(&wake.origin).await;
                self.registry.settle_wakeup(
                    &wake.origin,
                    outcome.unwrap_or(RunSettlement::Interrupted),
                    now,
                    usage,
                )?;
            }
            self.registry
                .repair_clock(&state.session_id, state.instance, now)?;
        }
        Ok(())
    }

    async fn journal_settlement(
        &self,
        origin: &LoopWakeOrigin,
    ) -> (Option<RunSettlement>, WakeUsage) {
        let Some(key) = SessionKey::from_key_string(&origin.key.session_id) else {
            return (None, WakeUsage::default());
        };
        match self.journal.get_events(&key, None, None).await {
            Ok(events) => fold_wake_run(&events, &origin.run_id),
            Err(error) => {
                tracing::warn!(%error, run_id = origin.run_id, "Could not read wakeup run evidence");
                (None, WakeUsage::default())
            }
        }
    }

    async fn reconcile_tasks(&self, task_id: Option<&str>) {
        let rows = match self.registry.list_runtime_rows() {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(%error, "Session wakeup event reconciliation could not read state");
                return;
            }
        };
        for row in rows.into_iter().filter(|row| row.state.is_adjustable()) {
            let state = row.state;
            let Some(watch) = state
                .task_watch
                .as_ref()
                .filter(|watch| !watch.settled && task_id.is_none_or(|id| watch.task_id == id))
            else {
                continue;
            };
            let key = LoopKey {
                session_id: state.session_id.clone(),
                instance_id: state.instance,
            };
            let source = self.tasks.as_ref().zip(self.task_source_lease.as_ref());
            let Some((tasks, source_lease)) =
                source.filter(|(_, lease)| lease.admit_notification().is_ok())
            else {
                if let Err(error) = self.registry.withdraw_task_source(&key, watch) {
                    tracing::warn!(%error, "Session wakeup task source withdrawal could not commit");
                }
                continue;
            };
            let Some(session) = SessionKey::from_key_string(&state.session_id) else {
                continue;
            };
            let grant = match authority(&state, &session, self.sessions.as_ref()).await {
                Ok(FireAuthority::Granted(grant)) => grant,
                Err(ExecutionError::Cancelled) => {
                    self.registry.transition_for(
                        &state.session_id,
                        state.instance,
                        LoopStatus::Stopped,
                        Some("Session wakeup authority was withdrawn".into()),
                    );
                    continue;
                }
                _ => continue,
            };
            let task_source = tasks.clone();
            let watch_for_read = watch.clone();
            let root = match state.agent_binding.as_ref() {
                Some(binding) => {
                    super::monitor::tool_session_key(&session, Some(binding)).to_key_string()
                }
                None => state.session_id.clone(),
            };
            match grant
                .carried()
                .reestablish(async move { task_source.observe(&root, &watch_for_read).await })
                .await
            {
                Ok(Some(observation)) => {
                    let result = if source_lease.admit_notification().is_ok() {
                        self.registry.observe_task(&key, watch, observation)
                    } else {
                        self.registry.withdraw_task_source(&key, watch)
                    };
                    if let Err(error) = result {
                        tracing::warn!(%error, "Session wakeup task observation could not commit");
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(%error, "Session wakeup task source could not be read")
                }
            }
        }
    }

    async fn observe_workflow(&self, state: &super::LoopState) {
        let (Some(tasks), Some(watch)) = (self.tasks.as_ref(), state.workflow_watch.as_ref())
        else {
            return;
        };
        if watch.terminal() || (watch.requires_confirmation() && state.is_paused()) {
            return;
        }
        let key = LoopKey {
            session_id: state.session_id.clone(),
            instance_id: state.instance,
        };
        let stopping = state.status == LoopStatus::Stopped;
        if stopping && !watch.owned_pending() {
            return;
        }
        let Some(session) = SessionKey::from_key_string(&state.session_id) else {
            return;
        };
        let observation = match authority(state, &session, self.sessions.as_ref()).await {
            Ok(FireAuthority::Granted(grant)) => {
                let (tasks, watch, session_id) =
                    (tasks.clone(), watch.clone(), state.session_id.clone());
                let registry = self.registry.clone();
                let instance = state.instance;
                grant
                    .carried()
                    .reestablish(async move {
                        let current = registry.read(&session_id)?;
                        let may_start = current
                            .as_ref()
                            .is_some_and(|row| row.state.status == LoopStatus::Active);
                        if !current.is_some_and(|row| {
                            row.state.instance == instance
                                && (row.state.status == LoopStatus::Stopped) == stopping
                                && row.state.workflow_watch.as_ref() == Some(&watch)
                        }) {
                            return Ok(None);
                        }
                        if stopping {
                            return watch
                                .cancel(&tasks, &session_id)
                                .await
                                .map(|next| next.map(|next| (next, None)));
                        }
                        if watch.team_launch() {
                            watch
                                .advance_team(&tasks, &session_id, may_start)
                                .await
                                .map(Some)
                        } else {
                            watch.advance(&tasks, &session_id).await.map(Some)
                        }
                    })
                    .await
            }
            _ if watch.legacy_pending() && !stopping => {
                Ok(Some((watch.awaiting_confirmation(), None)))
            }
            Ok(FireAuthority::Legacy | FireAuthority::Refused(_))
            | Err(ExecutionError::Cancelled) => {
                self.registry.transition_for(
                    &state.session_id,
                    state.instance,
                    LoopStatus::Stopped,
                    Some("Workflow creator authorization was revoked".into()),
                );
                return;
            }
            Ok(FireAuthority::Unknown(_)) => return,
            Err(error) => {
                tracing::warn!(%error, "Session wakeup workflow creator could not be verified");
                return;
            }
        };
        let result = observation.and_then(|observed| match observed {
            Some((next, reason)) => self.registry.commit_workflow(&key, watch, next, reason),
            None => Ok(()),
        });
        if let Err(error) = result {
            tracing::warn!(%error, "Session wakeup workflow observation could not commit");
        }
    }

    async fn observe_process(&self, state: &super::LoopState) {
        let Some(watch) = state
            .process_watch
            .as_ref()
            .filter(|watch| !watch.terminal && (state.is_adjustable() || watch.owned_pending()))
        else {
            return;
        };
        let Some(session) = SessionKey::from_key_string(&state.session_id) else {
            return;
        };
        let key = LoopKey {
            session_id: state.session_id.clone(),
            instance_id: state.instance,
        };
        let owner = super::monitor::tool_session_key(&session, state.agent_binding.as_ref());
        if state.status == LoopStatus::Stopped {
            watch.cancel_owned(&owner);
        } else {
            match authority(state, &session, self.sessions.as_ref()).await {
                Ok(FireAuthority::Granted(_)) => {}
                Ok(FireAuthority::Unknown(_)) | Err(_) => return,
                _ => {
                    if watch.owned_pending() {
                        self.registry.transition_for(
                            &key.session_id,
                            key.instance_id,
                            LoopStatus::Stopped,
                            Some("Monitored command creator authority was withdrawn".into()),
                        );
                        watch.cancel_owned(&owner);
                    }
                    return;
                }
            }
        }
        if let Err(error) = self
            .registry
            .observe_process(&key, watch, watch.snapshot(&owner))
        {
            tracing::warn!(%error, "Session wakeup process observation could not commit");
        }
    }

    async fn restore_target(
        &self,
        state: &LoopState,
        key: &SessionKey,
    ) -> Result<(Option<AdmittedTurn>, Arc<AgentInstance>), HandoffError> {
        let proof = if desktop_key(key) {
            let owner = state
                .owner_user_id
                .as_ref()
                .filter(|owner| Some(*owner) == state.creator_principal.as_ref())
                .ok_or(HandoffError::Forbidden)?;
            state
                .agent_binding
                .as_ref()
                .map(|binding| crate::session::events::RunHandoff {
                    input: crate::session::events::HandoffInput::Unverified,
                    agent_id: binding.agent_id.clone(),
                    revision: binding.revision,
                    owner_user_id: owner.clone(),
                    seed_turn_id: None,
                })
        } else if state.agent_binding.is_some() {
            return Err(HandoffError::Conflict);
        } else {
            None
        };
        restore_turn(&self.sessions, &self.agents, key, proof.as_ref()).await
    }

    async fn reconcile_batch(
        self: &Arc<Self>,
        state: &LoopState,
        deliveries: &mut JoinSet<()>,
        in_flight: &mut HashMap<String, ActiveDispatch>,
        task_runs: &mut HashMap<tokio::task::Id, String>,
    ) -> crate::error::Result<()> {
        use super::batch::BatchItemStatus;

        let Some(batch) = state
            .batch_watch
            .as_ref()
            .filter(|batch| batch.unfinished())
        else {
            return Ok(());
        };
        let key = LoopKey {
            session_id: state.session_id.clone(),
            instance_id: state.instance,
        };
        let Some(session) = SessionKey::from_key_string(&state.session_id) else {
            return Ok(());
        };
        let tracker = self.subagents.tracker();
        let grant = if state.status == LoopStatus::Stopped {
            None
        } else {
            match authority(state, &session, self.sessions.as_ref()).await {
                Ok(FireAuthority::Granted(grant)) => Some(grant),
                Ok(FireAuthority::Unknown(_)) | Err(_) => {
                    if state.is_active() && desktop_key(&session) {
                        self.registry.transition_for(
                            &key.session_id,
                            key.instance_id,
                            LoopStatus::Paused,
                            Some("Batch creator authority could not be verified".into()),
                        );
                    }
                    return Ok(());
                }
                _ => {
                    self.registry.transition_for(
                        &key.session_id,
                        key.instance_id,
                        LoopStatus::Stopped,
                        Some("Batch creator authority was withdrawn".into()),
                    );
                    None
                }
            }
        };
        for item in &batch.items {
            let id = item.id.to_string();
            match item.status {
                BatchItemStatus::Pending if grant.is_none() => {
                    self.registry
                        .settle_batch_item(&key, item.id, BatchItemStatus::Cancelled)?
                }
                BatchItemStatus::Dispatching | BatchItemStatus::Running => {
                    if grant.is_none() {
                        if let Some(ActiveDispatch::Batch(token)) = in_flight.get(&id) {
                            token.cancel();
                        }
                        tracker.cancel_in_scope(&id, Some(&key.session_id));
                    }
                    if !in_flight.contains_key(&id) {
                        self.registry.settle_batch_item(
                            &key,
                            item.id,
                            item.observe(tracker, &key.session_id),
                        )?;
                    }
                }
                _ => {}
            }
        }
        let Some(grant) = grant.filter(|_| state.status == LoopStatus::Active) else {
            return Ok(());
        };
        let capacity = MAX_DELIVERIES.saturating_sub(deliveries.len());
        if capacity == 0
            || !batch
                .items
                .iter()
                .any(|item| item.status == BatchItemStatus::Pending)
        {
            return Ok(());
        }
        let (turn, agent) = match self.restore_target(state, &session).await {
            Ok(target) => target,
            Err(error) => {
                if desktop_key(&session) {
                    tracing::warn!(?error, session = %state.session_id, "Batch agent could not be restored");
                    self.registry.transition_for(
                        &key.session_id,
                        key.instance_id,
                        LoopStatus::Paused,
                        Some(CHAT_UNAVAILABLE.into()),
                    );
                }
                return Ok(());
            }
        };
        for item in self.registry.reserve_batch_items(&key, capacity)? {
            let request = loop_continuation_request(state, &session, state.prompt.clone(), &grant);
            let id = item.id.to_string();
            let cancel = CancellationToken::new();
            let launch_cancel = cancel.clone();
            let launch_id = id.clone();
            let agent = agent.clone();
            let adapter = self.adapter.clone();
            let registry = self.registry.clone();
            let loop_key = key.clone();
            let desktop = turn.is_some();
            let turn = turn.clone();
            let task = deliveries.spawn(async move {
                let status = match serde_json::to_value(item.input) {
                    Ok(input) => match AdmittedTurn::scope(
                        turn,
                        request.run_id.clone(),
                        adapter.launch_loop_batch_item(
                            request, agent, &launch_id, input, launch_cancel.clone(),
                        ),
                    )
                    .await
                    {
                        Ok(()) => BatchItemStatus::Running,
                        Err(ExecutionError::DeliveryUnconfirmed) => return,
                        Err(ExecutionError::Cancelled) if desktop && !launch_cancel.is_cancelled() => {
                            if let Err(error) = registry.pause_batch_dispatch(&loop_key, item.id, CHAT_UNAVAILABLE) {
                                tracing::warn!(%error, dispatch_id = %launch_id, "Could not pause refused batch item");
                            }
                            return;
                        }
                        Err(ExecutionError::Cancelled) => BatchItemStatus::Cancelled,
                        Err(error) => {
                            tracing::debug!(%error, dispatch_id = %launch_id, "Native batch item refused before launch");
                            BatchItemStatus::Failed
                        }
                    },
                    Err(error) => {
                        tracing::warn!(%error, "Batch item could not be serialized");
                        BatchItemStatus::Failed
                    }
                };
                if let Err(error) = registry.settle_batch_item(&loop_key, item.id, status) {
                    tracing::warn!(%error, dispatch_id = %launch_id, "Could not commit native batch launch result");
                }
            });
            in_flight.insert(id.clone(), ActiveDispatch::Batch(cancel));
            task_runs.insert(task.id(), id);
        }
        Ok(())
    }

    async fn tick(
        self: &Arc<Self>,
        deliveries: &mut JoinSet<()>,
        in_flight: &mut HashMap<String, ActiveDispatch>,
        task_runs: &mut HashMap<tokio::task::Id, String>,
    ) -> crate::error::Result<()> {
        self.cancel_withdrawn_wakes(in_flight).await?;
        let now = now_ms() as u64;
        for row in self.registry.list_runtime_rows()? {
            let state = row.state;
            if state.creator_principal.is_none() {
                continue;
            }
            if let Some(wake) = state.wakeup.as_ref().filter(|wake| {
                wake.admitted_at_ms.is_some() && !in_flight.contains_key(&wake.origin.run_id)
            }) {
                let (outcome, usage) = self.journal_settlement(&wake.origin).await;
                self.registry.settle_wakeup(
                    &wake.origin,
                    outcome.unwrap_or(RunSettlement::Interrupted),
                    now,
                    usage,
                )?;
            }
            self.observe_workflow(&state).await;
            self.observe_process(&state).await;
            self.reconcile_batch(&state, deliveries, in_flight, task_runs)
                .await?;
            self.dispatch_due(state, now, deliveries, in_flight, task_runs)?;
        }
        Ok(())
    }

    async fn cancel_withdrawn_wakes(
        &self,
        in_flight: &mut HashMap<String, ActiveDispatch>,
    ) -> crate::error::Result<()> {
        for (run_id, dispatch) in in_flight {
            let ActiveDispatch::Wake {
                session,
                cancel_requested,
            } = dispatch
            else {
                continue;
            };
            if *cancel_requested {
                continue;
            }
            let permitted = self.registry.read(session)?.is_some_and(|row| {
                row.state.status != LoopStatus::Stopped
                    && row
                        .state
                        .wakeup
                        .is_some_and(|wake| wake.origin.run_id == *run_id)
            });
            if !permitted {
                // A withdrawn wake may still hold the run slot while waiting for concurrency.
                *cancel_requested = self.adapter.cancel(run_id).await.is_ok();
            }
        }
        Ok(())
    }

    fn dispatch_due(
        self: &Arc<Self>,
        state: LoopState,
        now: u64,
        deliveries: &mut JoinSet<()>,
        in_flight: &mut HashMap<String, ActiveDispatch>,
        task_runs: &mut HashMap<tokio::task::Id, String>,
    ) -> crate::error::Result<()> {
        if state.creator_principal.is_none() {
            return Ok(());
        }
        let Some((state, wake)) =
            self.registry
                .clock_due(&state.session_id, state.instance, now)?
        else {
            return Ok(());
        };
        if deliveries.len() >= MAX_DELIVERIES || in_flight.contains_key(&wake.origin.run_id) {
            return Ok(());
        }
        let runtime = self.clone();
        let run_id = wake.origin.run_id.clone();
        let session = state.session_id.clone();
        let task = deliveries.spawn(async move {
            if let Err(error) = runtime.deliver(state, wake).await {
                tracing::warn!(%error, "Session wakeup could not settle");
            }
        });
        in_flight.insert(
            run_id.clone(),
            ActiveDispatch::Wake {
                session,
                cancel_requested: false,
            },
        );
        task_runs.insert(task.id(), run_id);
        Ok(())
    }

    async fn deliver(&self, state: LoopState, wake: WakeIntent) -> crate::error::Result<()> {
        let Some(key) = SessionKey::from_key_string(&state.session_id) else {
            return self
                .registry
                .deny_pending(&wake.origin, "Session key is unavailable");
        };
        let (turn, agent) = match self.restore_target(&state, &key).await {
            Ok(target) => target,
            Err(error) if desktop_key(&key) => {
                tracing::warn!(?error, session = %state.session_id, "Wakeup agent could not be restored");
                return self
                    .registry
                    .pause_pending(&wake.origin, CHAT_UNAVAILABLE.into());
            }
            Err(_) => {
                return self
                    .registry
                    .pause_pending(&wake.origin, "Session wakeup agent is unavailable".into())
            }
        };
        let grant = match authority(&state, &key, self.sessions.as_ref()).await {
            Ok(FireAuthority::Granted(grant)) => grant,
            _ if desktop_key(&key) => {
                return self.registry.pause_pending(
                    &wake.origin,
                    "Wakeup creator authority could not be verified".into(),
                );
            }
            Err(ExecutionError::Failed(error)) => {
                tracing::debug!(%error, session = state.session_id, "Could not revalidate wakeup creator");
                return Ok(());
            }
            _ => {
                return self
                    .registry
                    .deny_pending(&wake.origin, "Session wakeup authority was withdrawn")
            }
        };
        let reasons = serde_json::to_string(&wake.reasons).unwrap_or_default();
        let prompt = format!(
            "Scheduled session wakeup ({reasons}). Continue the following objective:\n\n{}",
            state.prompt
        );
        let mut request = loop_continuation_request(&state, &key, prompt, &grant);
        request.run_id.clone_from(&wake.origin.run_id);
        self.execute_wakeup(&state, &wake, turn, agent, request)
            .await
    }

    async fn execute_wakeup(
        &self,
        state: &LoopState,
        wake: &WakeIntent,
        turn: Option<AdmittedTurn>,
        agent: Arc<AgentInstance>,
        request: RunRequest,
    ) -> crate::error::Result<()> {
        let key = &request.session_key;
        let base: Arc<dyn EventEmitter + Send + Sync> =
            Arc::new(GatewayEventEmitter::new(self.bus.clone()));
        let emitter = match (
            origin_fanout::channel_registry(),
            agent.origin_route(key).await,
        ) {
            (Some(registry), Some((channel, conversation))) => Arc::new(
                origin_fanout::OriginFanoutEmitter::new(base, registry, channel, conversation)
                    .with_derived_origin(),
            ),
            _ => base,
        };
        let desktop = desktop_key(key);
        let (result, user_cancelled) = dispatch_wake(
            wake.origin.clone(),
            self.stopping.clone(),
            AdmittedTurn::scope(
                turn,
                request.run_id.clone(),
                self.adapter.execute(request, agent, emitter),
            ),
        )
        .await;
        let outcome = match result {
            Ok(()) => RunSettlement::Completed,
            Err(ExecutionError::AgentBusy(_)) => return Ok(()),
            Err(ExecutionError::Cancelled) => RunSettlement::Cancelled,
            Err(error) => {
                tracing::warn!(%error, session = state.session_id, "Session wakeup run failed");
                RunSettlement::Failed
            }
        };
        let (recorded_outcome, usage) = self.journal_settlement(&wake.origin).await;
        let settled = self.registry.settle_wakeup(
            &wake.origin,
            recorded_outcome.unwrap_or(outcome),
            now_ms() as u64,
            usage,
        )?;
        if !settled && desktop && outcome == RunSettlement::Cancelled {
            if user_cancelled {
                return self.registry.cancel_pending(wake, now_ms() as u64);
            }
            if self.stopping.is_cancelled() {
                return Ok(());
            }
            return self
                .registry
                .pause_pending(&wake.origin, CHAT_UNAVAILABLE.into());
        }
        if !settled && outcome != RunSettlement::Completed {
            self.registry.pause_pending(
                &wake.origin,
                format!("Session wakeup was not admitted ({outcome:?})"),
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::types::policies::{SessionMode, MODE_SESSION_KEY};
    use crate::gateway::telecom::persisted_marker::PersistedTelecomMarker;
    use crate::looping::{batch::BatchWatch, Cadence, LoopStore};
    use crate::orchestrator::dispatch::TokenBreakdown;
    use crate::session::events::MessageContent;

    fn restored_request(state: &LoopState) -> RunRequest {
        let key = SessionKey::from_key_string(&state.session_id).unwrap();
        let grant = crate::scope::authority::Granted::legacy(&Default::default());
        loop_continuation_request(state, &key, state.prompt.clone(), &grant)
    }

    enum DuringPermitWait {
        ReplaceAgent,
        SettleTask,
        CancelThenShutdown,
        ShutdownThenCancel,
    }

    async fn cancel_waiting_clock(event: DuringPermitWait) -> (Arc<LoopRegistry>, WakeIntent) {
        use crate::gateway::{execution_engine::blocked_wakeup_engine, handoff::HandoffFixture};
        let (fixture, turn) = HandoffFixture::switched().await;
        let agent = fixture.agents.get("second").await.unwrap();
        let session = fixture.key.to_key_string();
        let mut state =
            LoopState::new(&session, "check", Cadence::Fixed { interval_ms: 1000 }, 100);
        state.creator_principal = Some(turn.owner_user_id.clone());
        state.owner_user_id = state.creator_principal.clone();
        state.agent_binding = Some(turn.binding.clone());
        state.next_wake_ms = Some(1100);
        if matches!(event, DuringPermitWait::SettleTask) {
            state.task_watch = Some(
                serde_json::from_value(serde_json::json!({
                    "task_id": "review", "created_at": 100, "status": "pending", "settled": false
                }))
                .unwrap(),
            );
        }
        let registry = Arc::new(LoopRegistry::default());
        let instance = registry
            .try_put(state, None)
            .unwrap()
            .unwrap()
            .state
            .instance;
        let (state, wake) = registry
            .clock_due(&session, instance, 1100)
            .unwrap()
            .unwrap();
        let mut request = restored_request(&state);
        request.run_id.clone_from(&wake.origin.run_id);
        let (engine, permits) = blocked_wakeup_engine("second");
        let runtime = WakeupRuntime::new(
            registry.clone(),
            fixture.agents.clone(),
            engine.clone(),
            agent.session_store(),
            crate::session::in_process::new_test_session_service(),
            Arc::new(GatewayEventBus::new()),
            None,
            Arc::default(),
        );
        let deliver = runtime.execute_wakeup(&state, &wake, Some(turn), agent, request);
        let abort = async {
            while engine.concurrency_snapshot().waiting == 0 {
                tokio::task::yield_now().await;
            }
            assert_eq!(
                engine.active_run_for_session(&session).as_deref(),
                Some(wake.origin.run_id.as_str())
            );
            if matches!(event, DuringPermitWait::ReplaceAgent) {
                assert!(
                    fixture
                        .agents
                        .set_allowed_users("second", Some(vec!["alice".into()]))
                        .await
                );
            }
            if matches!(event, DuringPermitWait::ShutdownThenCancel) {
                runtime.stopping.cancel();
            }
            engine.cancel(&wake.origin.run_id).await.unwrap();
            if matches!(event, DuringPermitWait::CancelThenShutdown) {
                runtime.stopping.cancel();
                let _ = runtime.adapter.cancel(&wake.origin.run_id).await;
            }
            if let Some(watch) = &state.task_watch {
                registry
                    .observe_task(
                        &wake.origin.key,
                        watch,
                        crate::looping::task_events::TaskWatchObservation {
                            status: crate::tasks::coordination::CoordTaskStatus::Completed,
                            outcome: Some(aleph_protocol::loop_wakeups::TaskOutcome::Completed),
                        },
                    )
                    .unwrap();
            }
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(deliver, abort)
        })
        .await
        .unwrap();
        result.unwrap();
        drop(permits);
        if matches!(event, DuringPermitWait::ShutdownThenCancel) {
            return (registry, wake);
        }
        let paused = registry.get(&session).unwrap();
        assert!(paused.is_paused());
        assert_eq!(paused.iterations_used, 0);
        registry.transition_for(&session, instance, LoopStatus::Active, None);
        (registry, wake)
    }

    #[tokio::test]
    async fn cancelled_while_waiting_for_a_permit_does_not_replay_on_resume() {
        let (registry, wake) = cancel_waiting_clock(DuringPermitWait::ReplaceAgent).await;
        let session = &wake.origin.key.session_id;
        let instance = wake.origin.key.instance_id;
        let due = registry.get(session).unwrap().next_wake_ms.unwrap();
        assert!(registry
            .clock_due(session, instance, due - 1)
            .unwrap()
            .is_none());
        let (_, next) = registry.clock_due(session, instance, due).unwrap().unwrap();
        assert_ne!(next.origin.run_id, wake.origin.run_id);
    }

    #[tokio::test]
    async fn successful_permit_cancel_before_shutdown_does_not_replay_on_resume() {
        let (registry, wake) = cancel_waiting_clock(DuringPermitWait::CancelThenShutdown).await;
        let key = &wake.origin.key;
        assert!(registry
            .clock_due(&key.session_id, key.instance_id, 1101)
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn shutdown_before_permit_cancel_retries_the_same_wake() {
        let (registry, wake) = cancel_waiting_clock(DuringPermitWait::ShutdownThenCancel).await;
        let key = &wake.origin.key;
        let (state, retry) = registry
            .clock_due(&key.session_id, key.instance_id, 1101)
            .unwrap()
            .unwrap();
        assert_eq!(state.iterations_used, 0);
        assert_eq!(retry, wake);
    }

    #[tokio::test]
    async fn cancelled_clock_preserves_task_settled_after_dispatch() {
        let (registry, clock) = cancel_waiting_clock(DuringPermitWait::SettleTask).await;
        let key = &clock.origin.key;
        let (state, next) = registry
            .clock_due(&key.session_id, key.instance_id, 1101)
            .unwrap()
            .unwrap();
        assert!(state.task_watch.unwrap().settled);
        assert_ne!(next.origin.run_id, clock.origin.run_id);
        assert_eq!(
            next.reasons,
            vec![crate::looping::wakeups::WakeReason::TaskSettled {
                task_id: "review".into(),
                status: aleph_protocol::loop_wakeups::TaskOutcome::Completed,
            }]
        );
        assert!(registry.admit_wakeup(&next.origin, 1102).unwrap());
        assert!(registry
            .settle_wakeup(
                &next.origin,
                RunSettlement::Completed,
                1103,
                WakeUsage::default()
            )
            .unwrap());
        assert!(registry
            .clock_due(&key.session_id, key.instance_id, 1104)
            .unwrap()
            .is_none());
    }

    #[test]
    fn reopened_batch_inherits_parent() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("loops.db");
        let session = SessionKey::main("batch").to_key_string();
        let watch = BatchWatch::new(vec![aleph_protocol::loop_wakeups::BatchItem {
            task: "review the layout".into(),
            agent_type: None,
            model: None,
            timeout_secs: None,
            context_summary: None,
            context: None,
        }])
        .unwrap();
        let mut state = LoopState::new(&session, "review", watch.cadence(), 1);
        state.batch_watch = Some(watch);
        state.inherited_mode = Some(SessionMode::Design);
        let registry = LoopRegistry::with_store(LoopStore::open(&path).unwrap()).unwrap();
        registry.try_put(state, None).unwrap().unwrap();
        drop(registry);

        let reopened = LoopRegistry::with_store(LoopStore::open(&path).unwrap()).unwrap();
        let restored = reopened.get(&session).unwrap();
        assert_eq!(restored.inherited_mode, Some(SessionMode::Design));
        assert_eq!(
            restored_request(&restored).metadata["inherited_session_mode"],
            "design"
        );
    }

    fn regular_loop(mode: Option<SessionMode>) -> LoopState {
        let session = SessionKey::main("regular").to_key_string();
        let mut state = LoopState::new(&session, "check", Cadence::Fixed { interval_ms: 10 }, 100);
        state.next_wake_ms = Some(110);
        state.inherited_mode = mode;
        state
    }

    fn start_due(registry: &LoopRegistry, mode: SessionMode) -> (LoopState, WakeIntent) {
        let state = regular_loop(Some(mode));
        let session = state.session_id.clone();
        let revision = registry.read(&session).unwrap().map(|row| row.revision);
        let row = registry.try_put(state, revision).unwrap().unwrap();
        registry
            .clock_due(&session, row.state.instance, 110)
            .unwrap()
            .unwrap()
    }

    #[test]
    fn retry_same_run_keeps_id() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("loops.db");
        let registry = LoopRegistry::with_store(LoopStore::open(&path).unwrap()).unwrap();
        let (mut edit, first) = start_due(&registry, SessionMode::Code);
        edit.inherited_mode = Some(SessionMode::Design);
        assert!(registry.commit_field_update(edit, false));
        drop(registry);

        let reopened = LoopRegistry::with_store(LoopStore::open(&path).unwrap()).unwrap();
        let key = &first.origin.key;
        let (restored, retry) = reopened
            .clock_due(&key.session_id, key.instance_id, 121)
            .unwrap()
            .unwrap();
        assert_eq!(retry.origin.run_id, first.origin.run_id);
        assert_eq!(
            restored_request(&restored).metadata["inherited_session_mode"],
            "code"
        );
    }

    #[test]
    fn redispatch_new_run_reads_edit() {
        let registry = LoopRegistry::default();
        let (original, first) = start_due(&registry, SessionMode::Code);
        let (replacement, next) = start_due(&registry, SessionMode::Design);
        assert_ne!(first.origin.run_id, next.origin.run_id);
        assert_eq!(
            restored_request(&original).metadata["inherited_session_mode"],
            "code"
        );
        assert_eq!(
            restored_request(&replacement).metadata["inherited_session_mode"],
            "design"
        );
    }

    #[test]
    fn legacy_loop_is_unattended_without_a_parent() {
        let state = regular_loop(None);
        assert!(serde_json::to_value(&state)
            .unwrap()
            .get("inherited_mode")
            .is_none());
        let session = state.session_id.clone();
        let registry = LoopRegistry::default();
        registry.put(state);
        let restored = registry.get(&session).unwrap();
        assert_eq!(restored.inherited_mode, None);
        let request = restored_request(&restored);
        assert!(crate::gateway::execution_engine::is_unattended(
            &request.metadata
        ));
        assert!(!request.metadata.contains_key("inherited_session_mode"));
        assert!(!request.metadata.contains_key(MODE_SESSION_KEY));
    }

    #[test]
    fn usage_counts_only_matching_brackets_and_marks_incomplete_attempts() {
        let started = |run_id: &str| SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: run_id.into(),
            project_root: None,
            envelope: None,
            telecom_provenance: PersistedTelecomMarker::Legacy,
            at: 0,
        };
        let finished = |run_id: &str, outcome| SessionEvent::RunFinished {
            run_id: run_id.into(),
            outcome,
            at: 0,
        };
        let reply = |input| SessionEvent::AssistantMessage {
            turn_id: uuid::Uuid::new_v4(),
            content: MessageContent {
                text: String::new(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            usage: Some(TokenBreakdown {
                input,
                output: 1,
                ..TokenBreakdown::default()
            }),
            model: None,
            model_provider: None,
            model_generation: None,
            at: 0,
        };
        let mut journal: Vec<_> = [
            started("manual-before"),
            reply(500),
            finished("manual-before", RunOutcome::Completed),
            started("wake"),
            reply(10),
            finished("wake", RunOutcome::Errored),
            started("wake"),
            reply(20),
            finished("wake", RunOutcome::Completed),
            started("manual-after"),
            reply(900),
            finished("manual-after", RunOutcome::Completed),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, event)| SessionEventRecord {
            seq: index as u64 + 1,
            event,
            created_at_ms: 0,
        })
        .collect();
        assert_eq!(
            fold_wake_run(&journal, "wake"),
            (
                Some(RunSettlement::Completed),
                WakeUsage {
                    measured_tokens: 32,
                    complete: true,
                }
            )
        );
        journal.remove(7);
        assert_eq!(
            fold_wake_run(&journal, "wake"),
            (
                Some(RunSettlement::Completed),
                WakeUsage {
                    measured_tokens: 11,
                    complete: false,
                }
            )
        );
        journal.remove(7);
        assert_eq!(
            fold_wake_run(&journal, "wake"),
            (
                None,
                WakeUsage {
                    measured_tokens: 11,
                    complete: false,
                }
            )
        );
    }
}
