use crate::gateway::{
    agent_instance::{AgentInstance, AgentRegistry, AgentState},
    caller_identity::{current_caller_user, current_session_control_user},
    handlers::{agent::AgentRunManager, chat::ChatSendParams},
    protocol::{JsonRpcResponse, INVALID_PARAMS},
    router::{DesktopChat, SessionKey},
    session_manager::SessionState,
    session_store::{error::SessionStoreError, types::SessionMetadata, SessionStore},
    visibility,
};
use crate::scope::{current_scope, ScopeAttribution};
use crate::session::events::TurnId;
use aleph_protocol::chat_handoff::{AgentBinding, SwitchAgent, SwitchBlock};
use serde_json::{json, Value};
use std::sync::{Arc, Weak};
use tokio::sync::{watch, OwnedMutexGuard};

#[derive(Debug, Clone)]
pub struct AdmittedTurn {
    pub(crate) chat_key: SessionKey,
    pub(crate) execution_key: SessionKey,
    pub(crate) binding: AgentBinding,
    pub(crate) owner_user_id: String,
    pub(crate) seed_turn_id: Option<TurnId>,
    pub(crate) goal_run_id: Option<String>,
    #[cfg(feature = "handoff-bench")]
    pub(crate) timer: Option<super::bench::SendTimer>,
    sessions: Weak<dyn SessionStore>,
    agents: Weak<AgentRegistry>,
}

impl PartialEq for AdmittedTurn {
    fn eq(&self, other: &Self) -> bool {
        self.chat_key == other.chat_key
            && self.execution_key == other.execution_key
            && self.binding == other.binding
            && self.owner_user_id == other.owner_user_id
            && self.seed_turn_id == other.seed_turn_id
    }
}

impl Eq for AdmittedTurn {}

// Like AcceptedMessage, this proof follows only the registered worker. A
// serialized request or a client-supplied metadata entry cannot reconstruct it.
tokio::task_local! {
    static TURN: (String, AdmittedTurn);
}

impl AdmittedTurn {
    pub(crate) fn is_active() -> bool {
        TURN.try_with(|_| ()).is_ok()
    }

    pub(crate) fn from_verified(
        key: &SessionKey,
        binding: AgentBinding,
        owner_user_id: String,
        sessions: &Arc<dyn SessionStore>,
        agents: &Arc<AgentRegistry>,
    ) -> Result<Self, HandoffError> {
        Ok(Self {
            chat_key: key.clone(),
            execution_key: execution_key(key, &binding)?,
            binding,
            owner_user_id,
            seed_turn_id: None,
            goal_run_id: None,
            #[cfg(feature = "handoff-bench")]
            timer: None,
            sessions: Arc::downgrade(sessions),
            agents: Arc::downgrade(agents),
        })
    }

    pub(super) fn current(key: &SessionKey) -> Option<(String, Self)> {
        TURN.try_with(|(run, turn)| (&turn.chat_key == key).then(|| (run.clone(), turn.clone())))
            .ok()
            .flatten()
    }

    #[cfg(feature = "handoff-bench")]
    pub(crate) fn take_timer(key: &SessionKey) -> Option<(String, super::bench::HandoffTimer)> {
        let (run, turn) = Self::current(key)?;
        Some((run, turn.timer?.take()?))
    }

    pub(crate) async fn current_agent(&self) -> Result<Arc<AgentInstance>, HandoffError> {
        let sessions = self.sessions.upgrade().ok_or(HandoffError::Unavailable)?;
        let agents = self.agents.upgrade().ok_or(HandoffError::Unavailable)?;
        let (turn, agent) = super::restore_turn(
            &sessions,
            &agents,
            &self.chat_key,
            Some(&self.run_handoff()),
        )
        .await?;
        if turn.as_ref() != Some(self) {
            return Err(HandoffError::Conflict);
        }
        Ok(agent)
    }

    pub(crate) fn watch_access(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        Some(self.agents.upgrade()?.watch_access())
    }

    pub(crate) async fn revalidate(
        &self,
        registering: Option<&AgentInstance>,
    ) -> Result<Arc<AgentRegistry>, HandoffError> {
        let sessions = self.sessions.upgrade().ok_or(HandoffError::Unavailable)?;
        let agents = self.agents.upgrade().ok_or(HandoffError::Unavailable)?;
        let (meta, binding) =
            HandoffService::owned_by(sessions.as_ref(), &self.chat_key, &self.owner_user_id)
                .await?;
        HandoffService::writable(&meta)?;
        if binding != self.binding || self.execution_key != execution_key(&self.chat_key, &binding)?
        {
            return Err(HandoffError::Conflict);
        }
        let user = Some(self.owner_user_id.as_str());
        if let Some(agent) = registering {
            if agent.id() != binding.agent_id {
                return Err(HandoffError::Conflict);
            }
            HandoffService::check_target(agent, user).await?;
            super::restore::check_owner_account(&meta)?;
            if !agents.is_current_instance(agent).await {
                return Err(HandoffError::Conflict);
            }
        } else {
            HandoffService::target_for(&agents, &binding.agent_id, user).await?;
        }
        Ok(agents)
    }

    pub(crate) fn capture(run: &str, key: &SessionKey) -> Option<Self> {
        TURN.try_with(|(id, turn)| (id == run && &turn.chat_key == key).then(|| turn.clone()))
            .ok()
            .flatten()
    }

    pub(crate) fn run_handoff(&self) -> crate::session::events::RunHandoff {
        crate::session::events::RunHandoff {
            agent_id: self.execution_key.agent_id().to_owned(),
            revision: self.binding.revision,
            owner_user_id: self.owner_user_id.clone(),
            seed_turn_id: self.seed_turn_id,
            input: crate::session::events::HandoffInput::Unverified,
        }
    }

    pub(crate) fn capture_tool(run: &str, execution_key: &SessionKey) -> Option<Self> {
        TURN.try_with(|(id, turn)| {
            (id == run && &turn.execution_key == execution_key).then(|| turn.clone())
        })
        .ok()
        .flatten()
    }

    pub(crate) fn for_continuation(key: &SessionKey) -> Option<Self> {
        TURN.try_with(|(_, turn)| (&turn.chat_key == key).then(|| turn.clone()))
            .ok()
            .flatten()
    }

    pub(super) fn current_sessions() -> Option<Arc<dyn SessionStore>> {
        TURN.try_with(|(_, turn)| turn.sessions.upgrade())
            .ok()
            .flatten()
    }

    pub(crate) fn author(run: &str) -> Option<String> {
        TURN.try_with(|(id, turn)| (id == run).then(|| turn.execution_key.agent_id().to_owned()))
            .ok()
            .flatten()
    }

    pub(crate) async fn scope<F: std::future::Future>(
        turn: Option<Self>,
        run: String,
        future: F,
    ) -> F::Output {
        match turn {
            Some(turn) => TURN.scope((run, turn), future).await,
            None => future.await,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum HandoffError {
    Conflict,
    Forbidden,
    Unavailable,
    Blocked(SwitchBlock),
}

impl HandoffError {
    pub fn into_response(self, id: Option<Value>) -> JsonRpcResponse {
        let reason = match self {
            Self::Conflict => json!("conflict"),
            Self::Forbidden => json!("forbidden"),
            Self::Unavailable => json!("unavailable"),
            Self::Blocked(reason) => json!(reason),
        };
        JsonRpcResponse::error_with_data(
            id,
            INVALID_PARAMS,
            "Chat agent admission refused",
            json!({"reason": reason}),
        )
    }
}

impl From<SessionStoreError> for HandoffError {
    fn from(error: SessionStoreError) -> Self {
        match error {
            SessionStoreError::ChatBindingConflict { .. } => Self::Conflict,
            _ => Self::Unavailable,
        }
    }
}

#[derive(Clone)]
pub struct HandoffService {
    sessions: Arc<dyn SessionStore>,
    agents: Arc<AgentRegistry>,
    runs: Weak<AgentRunManager>,
    // Serializes RPC submissions through registration, including busy lanes.
    // The engine's idle guard additionally excludes non-RPC claims at switch.
    submissions: Arc<crate::sync_primitives::KeyedAsyncLocks>,
    switches: Arc<crate::sync_primitives::KeyedAsyncLocks<watch::Sender<()>>>,
}

pub struct ChatAdmission {
    pub(crate) turn: AdmittedTurn,
    pub(crate) agent: Arc<AgentInstance>,
    draft: Option<DesktopChat>,
    _submission: OwnedMutexGuard<()>,
}

impl ChatAdmission {
    pub fn session(&self) -> &SessionKey {
        &self.turn.chat_key
    }
    pub fn agent(&self) -> Arc<AgentInstance> {
        self.agent.clone()
    }
    pub fn binding(&self) -> AgentBinding {
        self.turn.binding.clone()
    }
    pub fn first_session(&self) -> Option<&SessionMetadata> {
        self.draft.as_ref().map(DesktopChat::metadata)
    }

    pub async fn publish_first_send(
        &mut self,
        request: &crate::gateway::execution_engine::RunRequest,
        bus: &crate::gateway::event_bus::GatewayEventBus,
    ) -> Result<(), HandoffError> {
        let Some(mut draft) = self.draft.take() else {
            return Ok(());
        };
        if draft.key() != &request.session_key || caller()? != self.turn.owner_user_id {
            return Err(HandoffError::Forbidden);
        }
        let agents = self
            .turn
            .agents
            .upgrade()
            .ok_or(HandoffError::Unavailable)?;
        HandoffService::check_target(&self.agent, Some(&self.turn.owner_user_id)).await?;
        if !agents.is_current_instance(&self.agent).await {
            return Err(HandoffError::Conflict);
        }
        let directory = crate::gateway::busy_queue::validated_directory(request)
            .map_err(|_| HandoffError::Unavailable)?
            .filter(|binding| binding.selection.is_some());
        if let Some(binding) = &directory {
            draft.set_initial_directory(binding)?;
        }
        let sessions = self
            .turn
            .sessions
            .upgrade()
            .ok_or(HandoffError::Unavailable)?;
        sessions.create_desktop_chat(draft).await?;
        if let Some(binding) = directory {
            crate::gateway::handlers::session::directory_committed(
                self.session(),
                &binding,
                Some(bus),
            );
        }
        Ok(())
    }

    pub async fn register<F: std::future::Future>(self, run_id: String, future: F) -> F::Output {
        AdmittedTurn::scope(Some(self.turn), run_id, future).await
    }
}

pub(crate) fn desktop_key(key: &SessionKey) -> bool {
    // Only generation zero can have a creation record. /new creates an
    // ordinary successor and does not copy the previous chat's authority.
    matches!(key, SessionKey::Main { main_key, epoch: 0, .. } if main_key.starts_with("desktop."))
}

fn execution_key(key: &SessionKey, binding: &AgentBinding) -> Result<SessionKey, HandoffError> {
    let mut execution_key = key.clone();
    let SessionKey::Main { agent_id, .. } = &mut execution_key else {
        return Err(HandoffError::Forbidden);
    };
    *agent_id = binding.agent_id.clone();
    Ok(execution_key)
}

fn caller() -> Result<String, HandoffError> {
    let user = current_session_control_user().ok_or(HandoffError::Forbidden)?;
    if current_scope() != Some(ScopeAttribution::personal(&user)) {
        return Err(HandoffError::Forbidden);
    }
    Ok(user)
}

/// Watch switches separately so ordinary chat admission never invalidates a proof.
pub(crate) struct DelegationAccess {
    // Keep the weakly keyed slot alive through the last outstanding proof.
    _slot: Arc<tokio::sync::Mutex<watch::Sender<()>>>,
    switched: watch::Receiver<()>,
    agents: watch::Receiver<()>,
}

impl DelegationAccess {
    pub(crate) fn valid(&self) -> bool {
        matches!(self.switched.has_changed(), Ok(false))
            && matches!(self.agents.has_changed(), Ok(false))
    }
}

pub(crate) struct DelegationTurn {
    pub(crate) turn: AdmittedTurn,
    slot: Arc<tokio::sync::Mutex<()>>,
    pub(crate) access: DelegationAccess,
    pub(crate) stamp: uuid::Uuid,
    pub(crate) tool_permissions: crate::config::types::policies::ToolPermissionsConfig,
}

impl DelegationTurn {
    pub(crate) async fn deliver<T>(&self, enqueue: impl FnOnce() -> T) -> Result<T, HandoffError> {
        let _submission = self.slot.lock().await;
        if !self.access.valid() {
            return Err(HandoffError::Conflict);
        }
        let agent = self.turn.current_agent().await?;
        let _agents = self.turn.revalidate(Some(&agent)).await?;
        // AgentRegistry publishes revocations before replacing its live entry.
        let access = self.access.agents.borrow();
        if access.has_changed() {
            return Err(HandoffError::Conflict);
        }
        Ok(enqueue())
    }
}

impl HandoffService {
    pub(crate) async fn bind_delegation_agents(
        &self,
        owner: &Arc<crate::tasks::pr_delegation::runtime::Exclusive>,
        witnesses: Option<&std::collections::BTreeMap<String, uuid::Uuid>>,
    ) -> crate::tasks::pr_delegation::domain::Result<()> {
        self.agents.bind_delegation_agents(owner, witnesses).await
    }

    async fn delegation_access(&self, key: &SessionKey) -> DelegationAccess {
        let slot = self.switches.slot(&key.to_key_string());
        let switched = slot.lock().await.subscribe();
        DelegationAccess {
            _slot: slot,
            switched,
            agents: self.agents.watch_access(),
        }
    }

    /// History is for the verified owner, never a model executing in the chat.
    pub(crate) async fn delegation_history(
        &self,
        key: &SessionKey,
        proof: &crate::session::events::RunHandoff,
        history_agents: &std::collections::BTreeSet<String>,
        stamp: uuid::Uuid,
    ) -> Result<DelegationAccess, HandoffError> {
        let user = caller()?;
        if !desktop_key(key)
            || AdmittedTurn::is_active()
            || user != proof.owner_user_id
            || !history_agents.contains(&proof.agent_id)
        {
            return Err(HandoffError::Forbidden);
        }
        self.verify_delegation_agents(key, proof, history_agents, stamp)
            .await
            .map(|(access, _, _)| access)
    }

    pub(crate) async fn delegation_binding_changed(
        &self,
        key: &SessionKey,
        proof: &crate::session::events::RunHandoff,
        stamp: uuid::Uuid,
    ) -> bool {
        let agents = [proof.agent_id.clone()].into();
        self.verify_delegation_agents(key, proof, &agents, stamp)
            .await
            .is_ok_and(|(access, meta, current)| {
                current.revision > proof.revision && Self::writable(&meta).is_ok() && access.valid()
            })
    }

    async fn verify_delegation_agents(
        &self,
        key: &SessionKey,
        proof: &crate::session::events::RunHandoff,
        history_agents: &std::collections::BTreeSet<String>,
        stamp: uuid::Uuid,
    ) -> Result<(DelegationAccess, SessionMetadata, AgentBinding), HandoffError> {
        let user = &proof.owner_user_id;
        let access = self.delegation_access(key).await;
        if stamp != self.agents.delegation_stamp(&proof.agent_id).await {
            return Err(HandoffError::Forbidden);
        }
        let (meta, current) = Self::owned_by(self.sessions.as_ref(), key, user).await?;
        if current.revision < proof.revision
            || (current.revision == proof.revision && current.agent_id != proof.agent_id)
        {
            return Err(HandoffError::Conflict);
        }
        super::restore::check_owner_account(&meta)?;
        for id in history_agents {
            self.require_registered_agent(id).await?;
            Self::target_for(&self.agents, id, Some(user)).await?;
        }
        if !history_agents.contains(&current.agent_id) {
            self.require_registered_agent(&current.agent_id).await?;
            Self::target_for(&self.agents, &current.agent_id, Some(user)).await?;
        }
        Ok((access, meta, current))
    }

    pub(crate) async fn delegation_turn(
        &self,
        key: &SessionKey,
        proof: Option<&crate::session::events::RunHandoff>,
    ) -> Result<DelegationTurn, HandoffError> {
        if !desktop_key(key) {
            return Err(HandoffError::Forbidden);
        }
        let slot = self.submissions.slot(&key.to_key_string());
        let access = self.delegation_access(key).await;
        let (turn, agent) = match proof {
            Some(saved) => {
                self.require_registered_agent(&saved.agent_id).await?;
                let (turn, agent) =
                    super::restore_turn(&self.sessions, &self.agents, key, Some(saved)).await?;
                (turn.ok_or(HandoffError::Forbidden)?, agent)
            }
            None => {
                let current = self.try_snapshot(key).await?;
                self.require_registered_agent(&current.agent_id).await?;
                let turn = self.admit_turn(key, Some(current.revision)).await?;
                let agent = turn.current_agent().await?;
                (turn, agent)
            }
        };
        turn.revalidate(Some(&agent)).await?;
        Ok(DelegationTurn {
            stamp: self.agents.delegation_stamp(agent.id()).await,
            turn,
            slot,
            access,
            tool_permissions: agent.config().tool_permissions(),
        })
    }

    async fn require_registered_agent(&self, id: &str) -> Result<(), HandoffError> {
        if !self.agents.contains(id).await {
            return Err(HandoffError::Forbidden);
        }
        Ok(())
    }

    pub(crate) fn new(
        sessions: Arc<dyn SessionStore>,
        agents: Arc<AgentRegistry>,
        runs: Weak<AgentRunManager>,
    ) -> Self {
        Self {
            sessions,
            agents,
            runs,
            submissions: Default::default(),
            switches: Default::default(),
        }
    }

    async fn owned(
        &self,
        key: &SessionKey,
    ) -> Result<(SessionMetadata, AgentBinding), HandoffError> {
        Self::owned_by(self.sessions.as_ref(), key, &caller()?).await
    }

    pub(super) async fn owned_by(
        sessions: &dyn SessionStore,
        key: &SessionKey,
        user: &str,
    ) -> Result<(SessionMetadata, AgentBinding), HandoffError> {
        #[cfg(feature = "handoff-bench")]
        let _storage = super::bench::storage();
        let meta = sessions
            .get_metadata(key)
            .await?
            .ok_or(HandoffError::Forbidden)?;
        if key.is_tool_operation()
            || !visibility::session_visible_to(&meta, user)
            || meta.owner_user_id.as_deref() != Some(user)
            || ScopeAttribution::from_persisted(
                meta.owner_user_id.as_deref(),
                meta.scope_id.as_deref(),
            ) != Some(ScopeAttribution::personal(user))
            || meta.key != key.to_key_string()
            || meta.parent_session_key.is_some()
        {
            return Err(HandoffError::Forbidden);
        }
        if meta
            .origin_channel()
            .is_some_and(|channel| channel != "gui:chat")
        {
            return Err(HandoffError::Blocked(SwitchBlock::Shared));
        }
        let binding = sessions
            .chat_binding(key)
            .await?
            .ok_or(HandoffError::Blocked(SwitchBlock::UnknownOrigin))?;
        Ok((meta, binding))
    }

    async fn target(&self, id: &str) -> Result<Arc<AgentInstance>, HandoffError> {
        Self::target_for(&self.agents, id, current_caller_user().as_deref()).await
    }

    pub(super) async fn target_for(
        agents: &AgentRegistry,
        id: &str,
        user: Option<&str>,
    ) -> Result<Arc<AgentInstance>, HandoffError> {
        let agent = agents
            .get(id)
            .await
            .filter(|agent| agent.id() == id)
            .ok_or(HandoffError::Unavailable)?;
        Self::check_target(&agent, user).await?;
        Ok(agent)
    }

    async fn check_target(agent: &AgentInstance, user: Option<&str>) -> Result<(), HandoffError> {
        if !crate::config::types::agent_admits_user(agent.config().allowed_users.as_deref(), user) {
            return Err(HandoffError::Forbidden);
        }
        if matches!(
            agent.state().await,
            AgentState::Stopping | AgentState::Error { .. }
        ) {
            return Err(HandoffError::Unavailable);
        }
        Ok(())
    }

    pub(super) fn writable(meta: &SessionMetadata) -> Result<(), HandoffError> {
        if matches!(meta.state, Some(SessionState::Stopped))
            || matches!(
                meta.status.as_deref(),
                Some("closed" | "archived" | "read_only" | "stopped")
            )
        {
            return Err(HandoffError::Blocked(SwitchBlock::ReadOnly));
        }
        Ok(())
    }

    pub(crate) async fn admit_turn(
        &self,
        key: &SessionKey,
        revision: Option<u64>,
    ) -> Result<AdmittedTurn, HandoffError> {
        let owner = caller()?;
        let (meta, binding) = Self::owned_by(self.sessions.as_ref(), key, &owner).await?;
        Self::writable(&meta)?;
        if revision.unwrap_or(0) != binding.revision {
            return Err(HandoffError::Conflict);
        }
        AdmittedTurn::from_verified(key, binding, owner, &self.sessions, &self.agents)
    }

    pub(crate) async fn create_chat(&self, id: &str) -> Result<SessionKey, HandoffError> {
        caller()?;
        self.target(id).await?;
        Ok(self
            .sessions
            .create_desktop_chat(DesktopChat::new(id)?)
            .await?)
    }

    pub(crate) async fn send(
        &self,
        params: &ChatSendParams,
        routed: &SessionKey,
    ) -> Result<ChatAdmission, HandoffError> {
        let agent = &params.agent;
        let owner = caller()?;
        if agent
            .channel
            .as_deref()
            .is_some_and(|channel| channel != "gui:chat")
            || agent.peer_id.is_some()
            || agent.project_id.is_some()
            || agent.project_root.is_some()
        {
            return Err(HandoffError::Forbidden);
        }
        let draft = if params.independent_chat {
            if agent.session_key.is_some()
                || params.expected_revision.is_some()
                || params.queue_mode.is_some()
            {
                return Err(HandoffError::Forbidden);
            }
            let id = agent.agent_id.as_deref().unwrap_or("main");
            Some(DesktopChat::new(id)?)
        } else {
            if agent.agent_id.is_some()
                || agent.session_key.as_deref() != Some(routed.to_key_string().as_str())
            {
                return Err(HandoffError::Forbidden);
            }
            None
        };
        let key = draft.as_ref().map_or(routed, DesktopChat::key);
        let permit = self
            .submissions
            .slot(&key.to_key_string())
            .lock_owned()
            .await;
        let turn = if draft.is_some() {
            AdmittedTurn::from_verified(
                key,
                crate::gateway::session_store::types::initial_chat_binding(key),
                owner,
                &self.sessions,
                &self.agents,
            )?
        } else {
            self.admit_turn(key, params.expected_revision).await?
        };
        let agent = self.target(turn.execution_key.agent_id()).await?;
        Ok(ChatAdmission {
            turn,
            agent,
            draft,
            _submission: permit,
        })
    }

    async fn block(
        &self,
        key: &SessionKey,
        runs: &AgentRunManager,
        binding: &AgentBinding,
    ) -> Result<Option<SwitchBlock>, HandoffError> {
        let side = crate::gateway::btw::side_key_for(key);
        if !crate::gateway::busy_queue::pending_for(&side.to_key_string()).is_empty() {
            return Ok(Some(SwitchBlock::Queue));
        }
        // Transcript traffic is keyed by chat, tool activity by execution.
        // The two coincide until the first switch and on a return to the creator.
        let execution = execution_key(key, binding)?;
        let keys = std::iter::once(key).chain((&execution != key).then_some(&execution));
        for session in keys {
            let session_key = session.to_key_string();
            if !crate::gateway::busy_queue::pending_for(&session_key).is_empty()
                || crate::gateway::busy_queue::durable::desktop_pending(&session_key)
            {
                return Ok(Some(SwitchBlock::Queue));
            }
            if let Some(block) = runs.handoff_block(session).await {
                return Ok(Some(block));
            }
            if let Some(block) =
                crate::gateway::continuation_lifecycle::handoff_block(session).await?
            {
                return Ok(Some(block));
            }
        }
        Ok(None)
    }

    pub(crate) async fn snapshot(&self, key: &SessionKey) -> Option<AgentBinding> {
        self.try_snapshot(key).await.ok()
    }

    async fn try_snapshot(&self, key: &SessionKey) -> Result<AgentBinding, HandoffError> {
        if !desktop_key(key) {
            return Err(HandoffError::Forbidden);
        }
        let (meta, mut binding) = self.owned(key).await?;
        let runs = self.runs.upgrade().ok_or(HandoffError::Unavailable)?;
        binding.blocked = if Self::writable(&meta).is_err() {
            Some(SwitchBlock::ReadOnly)
        } else {
            self.block(key, &runs, &binding)
                .await
                .unwrap_or(Some(SwitchBlock::Uncertain))
        };
        Ok(binding)
    }

    pub(crate) async fn switch_agent(
        &self,
        change: SwitchAgent,
    ) -> Result<AgentBinding, HandoffError> {
        let key = SessionKey::from_key_string(&change.session_key)
            .filter(|key| key.to_key_string() == change.session_key)
            .ok_or(HandoffError::Forbidden)?;
        if change.request_id.trim().is_empty() || change.request_id.len() > 256 {
            return Err(HandoffError::Forbidden);
        }
        let _submission = self
            .submissions
            .slot(&change.session_key)
            .lock_owned()
            .await;
        let runs = self.runs.upgrade().ok_or(HandoffError::Unavailable)?;
        let idle = runs.lock_idle_session(&change.session_key).await;
        let (meta, binding) = self.owned(&key).await?;
        // Every successful change increments the revision. At a different
        // revision the store can only replay an owned receipt or reject it.
        if binding.revision != change.expected_revision {
            return Ok(self.sessions.switch_chat_agent(&change).await?);
        }
        Self::writable(&meta)?;
        self.target(&change.agent_id).await?;
        let execution = execution_key(&key, &binding)?;
        let _execution_idle = if execution == key {
            None
        } else {
            runs.lock_idle_session(&execution.to_key_string())
                .await
                .map_err(|_| HandoffError::Blocked(SwitchBlock::Running))?
        };
        if let Some(block) = self.block(&key, &runs, &binding).await? {
            return Err(HandoffError::Blocked(block));
        }
        let _idle = idle.map_err(|_| HandoffError::Blocked(SwitchBlock::Running))?;
        #[cfg(feature = "handoff-bench")]
        let storage = super::bench::storage();
        // Invalidate even on cancellation after the store has committed the switch.
        let switches = self.switches.slot(&change.session_key);
        let fence = switches.lock().await;
        fence.send_replace(());
        let binding = self.sessions.switch_chat_agent(&change).await?;
        drop(fence);
        #[cfg(feature = "handoff-bench")]
        {
            drop(storage);
            super::bench::switched(&change.request_id).map_err(|_| HandoffError::Unavailable)?;
        }
        Ok(binding)
    }
}

/// Recheck delayed deliveries and background wakeups while the engine holds its
/// admission permit, before publishing the run claim. Never acquire it again.
pub(crate) async fn check_registered_turn(
    key: &SessionKey,
    run_id: &str,
    agent: &AgentInstance,
) -> Result<(), crate::gateway::execution_engine::ExecutionError> {
    use crate::gateway::execution_engine::ExecutionError;
    if !desktop_key(key) {
        return Ok(());
    }
    if let Ok((run, turn)) = TURN.try_with(Clone::clone) {
        if run != run_id || &turn.chat_key != key {
            return Err(ExecutionError::Cancelled);
        }
        return turn
            .revalidate(Some(agent))
            .await
            .map(|_| ())
            .map_err(|error| {
                if turn.goal_run_id.as_deref() == Some(run_id) {
                    ExecutionError::GoalRegistrationRejected(error)
                } else {
                    ExecutionError::Cancelled
                }
            });
    }
    let binding = agent
        .session_store()
        .chat_binding(key)
        .await
        .map_err(|_| ExecutionError::Cancelled)?
        .ok_or(ExecutionError::Cancelled)?;
    if binding.revision != 0 || key.agent_id() != agent.id() || binding.agent_id != agent.id() {
        return Err(ExecutionError::Cancelled);
    }
    Ok(())
}
