//! Inbound Message Router
//!
//! Consumes the `ChannelRegistry`'s inbound message stream and routes
//! messages to the appropriate Agent/Session.

mod agent_resolver;
pub mod approval_callback;
mod command_handler;
mod dedup;
mod executor;
mod group_chat_handler;
mod permission;

mod types;

pub use command_handler::serialize_parsed_command;
pub use types::{
    ChannelConfig, ChannelPermissionLevel, ChannelPolicyConfig, DmPolicy, GroupPolicy,
    RoutingError, SlashAccessConfig, SLASH_COMMAND_MODE_KEY,
};

use crate::sync_primitives::Arc;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::{broadcast, Mutex};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use super::agent_instance::AgentRegistry;
use super::channel::{InboundMessage, OutboundMessage, CB_MESSAGE_ID_PREFIX};
use super::channel_policy::ChannelPolicyProjection;
use super::channel_registry::binding::ingress::{AcceptedBoundIngress, IngressReceipt};
use super::channel_registry::ChannelRegistry;

#[derive(Clone)]
pub(crate) enum BoundRoute {
    Authorized(InboundContext),
    Pairing(InboundContext),
}

#[derive(Debug)]
pub(crate) enum BoundRouteError {
    Ignored,
    ContextUnavailable,
}

#[derive(Clone)]
pub(crate) struct BoundRouteAuthority {
    pairing: PairingAuthority,
    linked_user: Option<(
        Arc<crate::gateway::security::store::SecurityStore>,
        crate::gateway::security::store::ActiveUser,
    )>,
}

pub(crate) struct BoundRoutePermit<'a> {
    pairing: PairingPermit<'a>,
    _linked_user: Option<std::sync::MutexGuard<'a, rusqlite::Connection>>,
}

impl BoundRoutePermit<'_> {
    pub(crate) fn bind_receipt(&mut self, token: &Arc<CancellationToken>) {
        self.pairing.bind_receipt(token);
    }
}

impl BoundRouteAuthority {
    pub(crate) fn linked_user_id(&self) -> Option<&str> {
        self.linked_user.as_ref().map(|(_, user)| user.id.as_str())
    }

    pub(crate) fn permit(&self) -> Option<BoundRoutePermit<'_>> {
        let pairing = self.pairing.permit()?;
        let linked_user = match &self.linked_user {
            Some((store, user)) => Some(store.active_user_permit(user)?),
            None => None,
        };
        Some(BoundRoutePermit {
            pairing,
            _linked_user: linked_user,
        })
    }
}

tokio::task_local! {
    static BOUND_REPLY: IngressReceipt;
}

use super::execution_adapter::ExecutionAdapter;
use super::handlers::group_chat::SharedOrchestrator;

use super::agent_env::AgentEnvStore;
use super::inbound_context::InboundContext;
use super::pair_loop_guard::{
    resolve_pair_loop_settings, PairLoopFacts, PairLoopGuard, PairLoopGuardConfig,
};
use super::pairing_store::{PairingAuthority, PairingPermit, PairingStore};
use super::routing_config::RoutingConfig;
use crate::command::CommandParser;
use crate::gateway::telecom::operator_control::OperatorControl;
use crate::gateway::telecom::SmsInboundMeta;
use crate::group_chat::GroupChatExecutor;
use crate::routing::config::{RouteBinding, SessionConfig};

use command_handler::{
    classify_clarification_command, classify_special_slash, strip_bot_mention,
    ClarificationCommand, SpecialSlash,
};
use dedup::InboundDedupTracker;
use types::check_link_access;

// Fallback for non-macOS platforms
#[cfg(not(target_os = "macos"))]
fn normalize_phone(phone: &str) -> String {
    let mut result = String::new();
    let mut chars = phone.chars().peekable();

    if chars.peek() == Some(&'+') {
        result.push('+');
        chars.next();
    }

    for c in chars {
        if c.is_ascii_digit() {
            result.push(c);
        }
    }

    // Add country code if missing (assume US)
    if !result.starts_with('+') && result.len() == 10 {
        result = format!("+1{}", result);
    } else if !result.starts_with('+') && result.len() == 11 && result.starts_with('1') {
        result = format!("+{}", result);
    }

    result
}

/// Inbound message router
pub struct InboundMessageRouter {
    pub(super) channel_registry: Arc<ChannelRegistry>,
    pub(super) pairing_store: Arc<dyn PairingStore>,
    pub(super) security_store: Option<Arc<crate::gateway::security::SecurityStore>>,
    pub(super) config: RoutingConfig,
    pub(super) channel_policy: Arc<ChannelPolicyProjection>,
    /// Agent registry for looking up agent instances
    pub(super) agent_registry: Option<Arc<AgentRegistry>>,
    /// Execution adapter for running agents
    pub(super) execution_adapter: Option<Arc<dyn ExecutionAdapter>>,
    /// Workspace manager for channel-level active agent lookup
    pub(super) workspace_manager: Option<Arc<AgentEnvStore>>,
    /// Route bindings for multi-tier agent resolution (peer → guild → channel → default)
    pub(super) route_bindings: Vec<RouteBinding>,
    /// Session configuration (`dm_scope`, `identity_links`)
    pub(super) route_session_config: SessionConfig,
    /// Default agent ID when no binding matches
    pub(super) default_agent_id: String,
    /// Inbound message deduplication tracker
    dedup_tracker: Mutex<InboundDedupTracker>,
    /// Pair-loop guard for explicit bot-authored traffic and bounded public SMS ingress.
    pair_loop_guard: Arc<PairLoopGuard>,
    /// Router-wide pair-loop-guard default, used when the message's channel
    /// declares no override.
    pair_loop_config: PairLoopGuardConfig,
    /// Group chat orchestrator
    pub(super) group_chat_orch: Option<SharedOrchestrator>,
    /// Group chat executor
    pub(super) group_chat_executor: Option<Arc<GroupChatExecutor>>,
    /// Active group chat sessions: "`channel_id:conversation_id`" -> `session_id`
    pub(super) active_group_sessions: Mutex<HashMap<String, String>>,

    /// LLM provider for intent classification and soul generation
    pub(super) llm_provider: Option<Arc<dyn crate::providers::AiProvider>>,
    /// Command parser for unified slash command resolution
    pub(super) command_parser: Option<Arc<CommandParser>>,
    /// Session manager for session lifecycle
    pub(super) session_store: Option<Arc<dyn super::session_store::SessionStore>>,
    /// App config for reading `output_mode` at runtime
    pub(super) app_config: Option<Arc<tokio::sync::RwLock<crate::Config>>>,
    /// Late-bound STT source for voice transcription
    voice_vault: Option<Arc<crate::gateway::security::SharedTokenManager>>,
    /// Generation provider registry for TTS
    pub(super) generation_registry:
        Option<Arc<crate::sync_primitives::RwLock<crate::generation::GenerationProviderRegistry>>>,
    /// Generation config for TTS
    /// Message coalescer for merging rapid-fire inbound messages
    coalescer: Option<super::coalescer::MessageCoalescer>,
    bound_coalescer: Option<super::coalescer::MessageCoalescer<IngressReceipt>>,
    /// Approval-callback sink — when injected, intercepts `cb_` callbacks; otherwise
    /// treated as normal messages.
    /// Used for in-channel button-callback approval flow.
    pub(super) approval_callback_sink: Option<Arc<dyn approval_callback::ApprovalCallbackSink>>,
    /// Exec-approval manager — resolves `/approve` and `/deny` channel replies
    /// against pending tool/sandbox approvals (HITL P2 text-fallback path,
    /// complementing the button-callback `approval_callback_sink`).
    pub(super) exec_approval_manager: Option<Arc<crate::exec::manager::ExecApprovalManager>>,
    /// Clarification manager — routes a reply back to a pending `ask_user`
    /// question instead of starting a new agent turn (HITL P4).
    pub(super) clarification_manager: Option<Arc<crate::clarification::ClarificationManager>>,
    /// Coord-task store — resolves a reply to a paused workflow `clarify` step.
    /// Unlike `ask_user` (in-memory), a clarify step's awaiting record is the
    /// durable `coord_task` row, so resolution is a stateless lookup that
    /// survives a restart. `None` → workflow clarify resolution disabled.
    pub(super) workflow_clarify_store: Option<Arc<dyn crate::tasks::coordination::CoordTaskStore>>,
    /// Wakes the team dispatcher after a clarify reply completes its task, so the
    /// now-unblocked dependents are picked up without waiting for the next tick.
    pub(super) dispatch_signal: Option<Arc<tokio::sync::Notify>>,
    /// Trusted A/B scope lifecycle: a public turn opens a
    /// [`PublicApprovalScope`] under this binding and retires it when the
    /// run finishes, regardless of disposition. `None` → A/B path disabled
    /// (the public run still happens, but the A/B scope ledger is not
    /// consulted and the B-stage disclosure path is closed).
    pub(super) operator_control: Option<Arc<OperatorControl>>,
    /// Private turn of public telecom runs (`[telecom_private_read]`).
    /// Effective only together with `operator_control`.
    pub(super) private_turn: Option<crate::gateway::telecom::PrivateTurnWiring>,
}

impl InboundMessageRouter {
    /// Create a new inbound message router (basic, without execution support)
    pub fn new(
        channel_registry: Arc<ChannelRegistry>,
        pairing_store: Arc<dyn PairingStore>,
        config: RoutingConfig,
    ) -> Self {
        Self {
            channel_registry,
            pairing_store,
            security_store: None,
            config,
            channel_policy: Arc::new(ChannelPolicyProjection::default()),
            agent_registry: None,
            execution_adapter: None,
            workspace_manager: None,
            route_bindings: Vec::new(),
            route_session_config: SessionConfig::default(),
            default_agent_id: "main".to_string(),
            dedup_tracker: Mutex::new(InboundDedupTracker::new()),
            pair_loop_guard: Arc::new(PairLoopGuard::new()),
            pair_loop_config: PairLoopGuardConfig::default(),
            group_chat_orch: None,
            group_chat_executor: None,
            active_group_sessions: Mutex::new(HashMap::new()),
            llm_provider: None,
            command_parser: None,
            session_store: None,
            app_config: None,
            voice_vault: None,
            generation_registry: None,
            coalescer: None,
            bound_coalescer: None,
            approval_callback_sink: None,
            exec_approval_manager: None,
            clarification_manager: None,
            workflow_clarify_store: None,
            dispatch_signal: None,
            operator_control: None,
            private_turn: None,
        }
    }

    /// Create a new inbound message router with full execution support
    pub fn with_execution(
        channel_registry: Arc<ChannelRegistry>,
        pairing_store: Arc<dyn PairingStore>,
        config: RoutingConfig,
        agent_registry: Arc<AgentRegistry>,
        execution_adapter: Arc<dyn ExecutionAdapter>,
    ) -> Self {
        let mut router = Self::new(channel_registry, pairing_store, config);
        router.agent_registry = Some(agent_registry);
        router.execution_adapter = Some(execution_adapter);
        router
    }

    /// Set the user authority used to validate linked channel senders.
    pub fn with_security_store(
        mut self,
        store: Arc<crate::gateway::security::SecurityStore>,
    ) -> Self {
        self.security_store = Some(store);
        self
    }

    /// Set the workspace manager for channel-level active agent lookup
    pub fn with_workspace_manager(mut self, manager: Arc<AgentEnvStore>) -> Self {
        self.workspace_manager = Some(manager);
        self
    }

    /// Set route bindings for multi-tier agent resolution
    pub fn with_route_bindings(
        mut self,
        bindings: Vec<RouteBinding>,
        session_config: SessionConfig,
        default_agent: impl Into<String>,
    ) -> Self {
        self.route_bindings = bindings;
        self.route_session_config = session_config;
        self.default_agent_id = default_agent.into();
        self
    }

    /// Enable group chat support
    pub fn with_group_chat(
        mut self,
        orch: SharedOrchestrator,
        executor: Arc<GroupChatExecutor>,
    ) -> Self {
        self.group_chat_orch = Some(orch);
        self.group_chat_executor = Some(executor);
        self
    }

    /// Set the LLM provider for intent classification and soul generation
    pub fn with_llm_provider(mut self, provider: Arc<dyn crate::providers::AiProvider>) -> Self {
        self.llm_provider = Some(provider);
        self
    }

    /// Wire the HITL managers so `/approve` `/deny` replies and replies to a
    /// pending `ask_user` are intercepted before starting a new agent turn.
    pub fn with_hitl(
        mut self,
        exec_approval_manager: Arc<crate::exec::manager::ExecApprovalManager>,
        clarification_manager: Arc<crate::clarification::ClarificationManager>,
    ) -> Self {
        self.exec_approval_manager = Some(exec_approval_manager);
        self.clarification_manager = Some(clarification_manager);
        self
    }

    /// Wire workflow `clarify` resolution: a reply to a paused clarify step is
    /// completed against its durable `coord_task` (not the in-memory
    /// `ask_user` registry), then the dispatcher is signalled to unblock the
    /// step's dependents.
    pub fn with_workflow_clarify(
        mut self,
        coord_store: Arc<dyn crate::tasks::coordination::CoordTaskStore>,
        dispatch_signal: Arc<tokio::sync::Notify>,
    ) -> Self {
        self.workflow_clarify_store = Some(coord_store);
        self.dispatch_signal = Some(dispatch_signal);
        self
    }

    /// Set the command parser for dynamic slash command resolution
    pub fn with_command_parser(mut self, parser: Arc<CommandParser>) -> Self {
        self.command_parser = Some(parser);
        self
    }

    /// Set the session store for session lifecycle operations
    pub fn with_session_store(mut self, sm: Arc<dyn super::session_store::SessionStore>) -> Self {
        self.session_store = Some(sm);
        self
    }

    /// Set the app config for reading `output_mode` at runtime
    pub fn with_app_config(mut self, config: Arc<tokio::sync::RwLock<crate::Config>>) -> Self {
        self.app_config = Some(config);
        self
    }

    /// Set the late-bound STT source for voice transcription
    pub fn with_voice_vault(
        mut self,
        vault: Arc<crate::gateway::security::SharedTokenManager>,
    ) -> Self {
        self.voice_vault = Some(vault);
        self
    }

    pub fn with_voice_output(
        mut self,
        registry: Arc<
            crate::sync_primitives::RwLock<crate::generation::GenerationProviderRegistry>,
        >,
    ) -> Self {
        self.generation_registry = Some(registry);
        self
    }

    /// Set the message coalescer for merging rapid-fire inbound messages.
    ///
    /// When enabled, messages from the same conversation (or Telegram media group)
    /// are buffered and merged before being handed off to the agent loop.
    pub fn with_coalescer(mut self, config: super::coalescer::CoalescingConfig) -> Self {
        self.bound_coalescer = Some(super::coalescer::MessageCoalescer::with_metadata(
            config.clone(),
        ));
        self.coalescer = Some(super::coalescer::MessageCoalescer::new(config));
        self
    }

    /// Tune the pair-loop guard. Defaults (20 events / 60s window /
    /// 60s cooldown, enabled) are applied when this builder is not called.
    pub const fn with_bot_loop_protection(mut self, config: PairLoopGuardConfig) -> Self {
        self.pair_loop_config = config;
        self
    }

    /// Inject the approval-callback sink to enable in-channel button approve/deny dispatch.
    pub fn with_approval_callback_sink(
        mut self,
        sink: Arc<dyn approval_callback::ApprovalCallbackSink>,
    ) -> Self {
        self.approval_callback_sink = Some(sink);
        self
    }

    /// Wire the trusted A/B scope lifecycle. While the inbound router is
    /// the only place that opens a `PublicApprovalScope` for an
    /// incoming public SMS, this single hook lets the binary inject
    /// the same `OperatorControl` used by the JSON-RPC handlers
    /// (registered through
    /// [`crate::gateway::telecom::operator_control::register_handlers`]).
    /// `None` keeps the A/B path disabled and the public run still
    /// completes normally.
    pub fn with_operator_control(mut self, control: Arc<OperatorControl>) -> Self {
        self.operator_control = Some(control);
        self
    }

    /// Enable the public private turn (`[telecom_private_read]`): public SMS
    /// runs are offered `request_private_lookup`, and an approved lookup
    /// goes through the A/B operator approvals. Without
    /// [`Self::with_operator_control`] this has no effect.
    pub fn with_private_turn(mut self, wiring: crate::gateway::telecom::PrivateTurnWiring) -> Self {
        self.private_turn = Some(wiring);
        self
    }

    /// Use the policy handle also held by the runtime activation handler.
    pub fn with_channel_policy(mut self, policy: Arc<ChannelPolicyProjection>) -> Self {
        self.channel_policy = policy;
        self
    }

    /// Register channel-specific configuration at boot.
    pub fn register_channel_config(&mut self, channel_id: &str, config: ChannelConfig) {
        self.channel_policy.set_config(channel_id, config);
    }
    /// Register a per-channel pair-loop-guard override.
    ///
    /// The operator's key is `bot_loop_protection` inside the channel's
    /// `access` block; it is read per channel so one noisy channel can widen
    /// or disable the guard without changing every other channel. Channels
    /// without an override keep the router-wide default.
    pub fn register_pair_loop_override(&mut self, channel_id: &str, config: PairLoopGuardConfig) {
        self.channel_policy.set_pair_loop(channel_id, config);
    }
    /// Effective pair-loop-guard config for one inbound message: the
    /// channel's override when it declares one, else the router-wide default.
    fn pair_loop_config_for(&self, channel_id: &str) -> PairLoopGuardConfig {
        resolve_pair_loop_settings(
            self.channel_policy.pair_loop(channel_id).as_ref(),
            Some(&self.pair_loop_config),
            true,
        )
    }

    /// Start consuming inbound messages
    pub async fn start(self: Arc<Self>) -> Option<tokio::task::JoinHandle<()>> {
        self.start_with_shutdown(CancellationToken::new()).await
    }

    /// Start the loop with a shutdown signal owned by the caller.
    pub async fn start_with_shutdown(
        self: Arc<Self>,
        shutdown: CancellationToken,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let rx = self.channel_registry.take_inbound_receiver()?;
        let bound = self.channel_registry.open_bound_inbox(&self).await;
        Some(tokio::spawn(async move {
            tokio::join!(
                self.clone().run_loop(rx, shutdown.clone()),
                self.run_bound_inbox(bound, shutdown),
            );
        }))
    }

    pub(crate) async fn capture_bound_route(
        &self,
        message: &InboundMessage,
    ) -> Result<(BoundRoute, Arc<ChannelConfig>, BoundRouteAuthority), BoundRouteError> {
        if executor::telecom_public_from_message_meta(&message.metadata).is_some() {
            return Err(BoundRouteError::Ignored);
        }
        let (agent_id, resolved_route) = self
            .resolve_agent_id_async(message)
            .await
            .unwrap_or_else(|| (self.default_agent_id.clone(), None));
        if let Some(registry) = &self.agent_registry {
            if let Some(allowed_links) = registry.get_allowed_links(&agent_id).await {
                check_link_access(&allowed_links, message.channel_id.as_str(), &agent_id)
                    .map_err(|_| BoundRouteError::Ignored)?;
            }
        }
        let context = self.base_context_with_agent(message, &agent_id, resolved_route.as_ref());
        let policy = self
            .channel_policy
            .capture(message.channel_id.as_str())
            .unwrap_or_default();
        let authority = self
            .pairing_store
            .capture_authority(message.channel_id.as_str(), &context.sender_normalized);
        let (mut route, linked_user) = match self
            .evaluate_permission(context, (*policy).clone())
            .await
            .map_err(|_| BoundRouteError::Ignored)?
        {
            permission::PermissionDecision::Authorized(context, user) => {
                let linked = match user {
                    Some(user) => Some((
                        self.security_store
                            .clone()
                            .ok_or(BoundRouteError::Ignored)?,
                        user,
                    )),
                    None => None,
                };
                (BoundRoute::Authorized(context), linked)
            }
            permission::PermissionDecision::PairingRequired(context) => {
                (BoundRoute::Pairing(context), None)
            }
        };
        let (BoundRoute::Authorized(context) | BoundRoute::Pairing(context)) = &mut route;
        self.resolve_context_epoch(context)
            .await
            .map_err(|_| BoundRouteError::ContextUnavailable)?;
        Ok((
            route,
            policy,
            BoundRouteAuthority {
                pairing: authority,
                linked_user,
            },
        ))
    }

    async fn run_bound_inbox(
        self: Arc<Self>,
        mut inbox: tokio::sync::mpsc::Receiver<AcceptedBoundIngress>,
        shutdown: CancellationToken,
    ) {
        let mut workers = JoinSet::new();
        let mut ticker = tokio::time::interval(Duration::from_millis(50));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut pending = std::collections::VecDeque::new();
        let mut drained = false;
        loop {
            while workers.len() < 32 {
                let Some(accepted) = pending.pop_front() else {
                    break;
                };
                let router = self.clone();
                workers.spawn(async move { router.dispatch_bound(accepted).await });
            }
            if drained && pending.is_empty() {
                break;
            }
            tokio::select! {
                _ = shutdown.cancelled(), if !inbox.is_closed() => inbox.close(),
                joined = workers.join_next(), if !workers.is_empty() => log_worker_exit(joined),
                _ = ticker.tick(), if self.bound_coalescer.is_some() && pending.is_empty() && !drained => {
                    if let Some(coalescer) = &self.bound_coalescer {
                        pending.extend(coalescer.tick_with().into_iter().map(|(message, receipt)| AcceptedBoundIngress { message, receipt }));
                    }
                }
                next = inbox.recv(), if !drained && pending.is_empty() && workers.len() < 32 => {
                    if let Some(accepted) = next {
                        pending.extend(self.coalesce_bound(accepted));
                    } else {
                        drained = true;
                        if let Some(coalescer) = &self.bound_coalescer {
                            pending.extend(coalescer.flush_all_with().into_iter().map(|(message, receipt)| AcceptedBoundIngress { message, receipt }));
                        }
                    }
                }
            }
        }
        while let Some(joined) = workers.join_next().await {
            log_worker_exit(Some(joined));
        }
    }

    pub(super) fn coalesce_bound(
        &self,
        accepted: AcceptedBoundIngress,
    ) -> Vec<AcceptedBoundIngress> {
        if !accepted.receipt.is_live() {
            return Vec::new();
        }
        let Some(coalescer) = &self.bound_coalescer else {
            return vec![accepted];
        };
        if !matches!(accepted.receipt.route.as_ref(), BoundRoute::Authorized(_))
            || accepted
                .message
                .id
                .as_str()
                .starts_with(CB_MESSAGE_ID_PREFIX)
            || accepted.message.text.trim_start().starts_with('/')
        {
            return vec![accepted];
        }
        coalescer
            .push_with(accepted.message, accepted.receipt, compatible_bound_replies)
            .into_iter()
            .map(|(message, receipt)| AcceptedBoundIngress { message, receipt })
            .collect()
    }

    pub(super) async fn dispatch_bound(&self, accepted: AcceptedBoundIngress) {
        let AcceptedBoundIngress { message, receipt } = accepted;
        if !receipt.is_live() {
            info!(channel = %message.channel_id, "Discarded revoked Bound ingress");
            return;
        }
        if !self.pair_loop_check(&message) {
            return;
        }
        let result = BOUND_REPLY
            .scope(receipt.clone(), async {
                match receipt.route.as_ref() {
                    BoundRoute::Pairing(context) => self.send_pairing_request(context).await,
                    BoundRoute::Authorized(context) => {
                        let mut context = context.clone();
                        context.message = message;
                        context.ingress_receipt = Some(receipt.clone());
                        self.handle_routed_message(context.message.clone(), Some(context))
                            .await
                    }
                }
            })
            .await;
        if let Err(error) = result {
            warn!(%error, "Bound ingress dispatch failed");
        }
    }

    fn policy_for_context(&self, ctx: &InboundContext) -> Option<ChannelConfig> {
        ctx.ingress_receipt
            .as_ref()
            .map(|receipt| (*receipt.policy).clone())
            .or_else(|| self.channel_policy.get(ctx.message.channel_id.as_str()))
    }

    async fn send_inbound_reply(
        &self,
        channel_id: &super::channel::ChannelId,
        message: OutboundMessage,
    ) -> super::channel::ChannelResult<super::channel::SendResult> {
        send_with_ingress_receipt(
            &self.channel_registry,
            channel_id,
            message,
            BOUND_REPLY.try_with(Clone::clone).ok(),
        )
        .await
    }

    /// Admit an inbound message to the coalescer, or bypass it.
    ///
    /// A typed public SMS (`MessageMeta::Sms`) NEVER enters a coalescing
    /// buffer: merging keeps only the first fragment's metadata/channel, which
    /// would drop SMS isolation metadata, let ordinary text ride into a public
    /// run, and bury a `/stop` inside a merged body. It is returned as-is so it
    /// reaches `handle_message` individually. Because SMS never enters a
    /// buffer, the tick/shutdown flush paths can never emit one either. The
    /// check is the typed derivation, never a channel-string/metadata-text
    /// inference. Non-SMS messages coalesce exactly as before.
    fn admit_to_coalescer(&self, msg: InboundMessage) -> Vec<InboundMessage> {
        if executor::telecom_public_from_message_meta(&msg.metadata).is_some() {
            return vec![msg];
        }
        match self.coalescer {
            Some(ref coalescer) => coalescer.push(msg),
            None => vec![msg],
        }
    }

    /// Main message processing loop
    async fn run_loop(
        self: Arc<Self>,
        mut rx: broadcast::Receiver<InboundMessage>,
        shutdown: CancellationToken,
    ) {
        info!("InboundMessageRouter started");
        let mut workers = JoinSet::new();

        let has_coalescer = self.coalescer.is_some();

        if has_coalescer {
            // Coalescing path: use tokio::select! to interleave recv + tick
            let mut tick_interval = tokio::time::interval(Duration::from_millis(50));
            // The first tick completes immediately; consume it.
            tick_interval.tick().await;

            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    joined = workers.join_next(), if !workers.is_empty() => log_worker_exit(joined),
                    msg = rx.recv() => {
                        match msg {
                            Ok(msg) => {
                                // Deduplication check
                                if !self.dedup_check(&msg).await {
                                    continue;
                                }
                                // Pair-loop guard (no-op for ordinary human senders)
                                if !self.pair_loop_check(&msg) {
                                    continue;
                                }

                                if self.coalescer.is_some() {
                                    let immediate = self.admit_to_coalescer(msg);
                                    for flushed in immediate {
                                        let router = self.clone();
                                        workers.spawn(async move {
                                            if let Err(e) = router.handle_message(flushed).await {
                                                error!("Failed to handle coalesced message: {}", e);
                                            }
                                        });
                                    }
                                }
                            }
                            // Lagged only means this receiver fell behind and
                            // some frames were dropped — the stream is still
                            // live. Breaking here would permanently kill the
                            // router after one burst.
                            Err(broadcast::error::RecvError::Lagged(n)) => {
                                warn!(skipped = n, "Inbound stream lagged; dropped messages");
                            }
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                    _ = tick_interval.tick() => {
                        if let Some(ref coalescer) = self.coalescer {
                            let flushed = coalescer.tick();
                            for msg in flushed {
                                let router = self.clone();
                                workers.spawn(async move {
                                    if let Err(e) = router.handle_message(msg).await {
                                        error!("Failed to handle coalesced message: {}", e);
                                    }
                                });
                            }
                        }
                    }
                }
            }

            // Graceful shutdown: flush remaining coalescer buffers
            if let Some(ref coalescer) = self.coalescer {
                let remaining = coalescer.flush_all();
                if !remaining.is_empty() {
                    info!(
                        pending_buffers = remaining.len(),
                        "Flushing coalescing buffers on shutdown"
                    );
                    for msg in remaining {
                        let router = self.clone();
                        if let Err(e) = router.handle_message(msg).await {
                            error!("Failed to handle flushed message on shutdown: {}", e);
                        }
                    }
                }
            }
        } else {
            // No coalescer — original direct-dispatch path (backward compatible)
            loop {
                let received = tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    joined = workers.join_next(), if !workers.is_empty() => {
                        log_worker_exit(joined);
                        continue;
                    }
                    received = rx.recv() => received,
                };
                let msg = match received {
                    Ok(msg) => msg,
                    // Lagged = frames dropped but the stream is still live;
                    // only Closed terminates the router loop.
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        warn!(skipped = n, "Inbound stream lagged; dropped messages");
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if !self.dedup_check(&msg).await {
                    continue;
                }
                if !self.pair_loop_check(&msg) {
                    continue;
                }

                let router = self.clone();
                workers.spawn(async move {
                    let (reply_channel, reply_conversation) =
                        (msg.channel_id.clone(), msg.conversation_id.clone());
                    if let Err(e) = router.handle_message(msg).await {
                        error!("Failed to handle inbound message: {}", e);
                        // Belt-and-braces honesty: an unroutable agent must
                        // not be a silent black hole — the sender gets no
                        // reply on EVERY message otherwise. One line telling
                        // them what broke turns a bricked channel into a
                        // self-explaining one. Best-effort (the channel may
                        // itself be the broken part).
                        if let RoutingError::AgentNotFound(agent) = &e {
                            // Honest wording: workspace-binding ghosts are
                            // auto-cleared by the resolver's existence gate,
                            // but a route-binding or default-agent ghost is
                            // config the router must not rewrite — so promise
                            // nothing, just say what broke and how to fix it.
                            let text = aleph_i18n::notifications::missing_agent(
                                router.resolve_locale().await.0,
                                &agent.to_string(),
                            );
                            let out = crate::gateway::channel::OutboundMessage::text(
                                reply_conversation.as_str(),
                                &text,
                            );
                            if let Err(se) = router.channel_registry.send(&reply_channel, out).await
                            {
                                warn!("Failed to deliver agent-not-found notice: {se}");
                            }
                        }
                    }
                });
            }
        }

        drop(rx);
        while let Some(joined) = workers.join_next().await {
            log_worker_exit(Some(joined));
        }
        info!("InboundMessageRouter stopped");
    }

    /// Check pair-loop guard for explicit loop-prone inbound messages.
    /// Returns `true` when the message is allowed through, `false` when the
    /// pair has been suppressed (drop silently to avoid feeding the loop).
    ///
    /// Public SMS has no reliable typed relay-origin flag. Rather than infer
    /// identity from text, source channel, raw metadata or custom payload, fail
    /// closed with the existing bounded in-memory guard keyed only by typed
    /// `SmsInboundMeta` transport facts: binding + peer + provider account +
    /// service address. Defaults cap each key at 20 events / 60s with a 60s
    /// cooldown; distinct bindings, peers, provider accounts or service
    /// addresses do not share the budget.
    fn pair_loop_check(&self, msg: &InboundMessage) -> bool {
        if let Some(meta) = SmsInboundMeta::from_message(msg) {
            // Public cancellation must remain reachable during SMS cooldown.
            // Use the executor's classifier; do not spend or reset the loop
            // budget for Stop aliases. Both receive paths still deduplicate first.
            if matches!(classify_special_slash(&msg.text), Some(SpecialSlash::Stop)) {
                return true;
            }
            let facts = PairLoopFacts {
                scope_id: meta.binding_ref.as_str(),
                conversation_id: meta.peer_address.as_str(),
                sender_id: meta.provider_account_id.as_str(),
                receiver_id: meta.service_address.as_str(),
            };
            let result = self
                .pair_loop_guard
                .record_and_check(&facts, &self.pair_loop_config_for(msg.channel_id.as_str()));
            if result.suppressed {
                warn!(
                    binding_ref = %meta.binding_ref,
                    provider_account_id = %meta.provider_account_id,
                    retry_after_secs = result.retry_after.map_or(0, |d| d.as_secs()),
                    reason = %result.reason.as_deref().unwrap_or(""),
                    "pair-loop guard suppressed public SMS inbound message"
                );
                return false;
            }
            return true;
        }

        if !msg.is_bot_authored() {
            return true;
        }
        let facts = PairLoopFacts {
            scope_id: msg.channel_id.as_str(),
            conversation_id: msg.conversation_id.as_str(),
            sender_id: msg.sender_id.as_str(),
            receiver_id: msg.channel_id.as_str(),
        };
        let result = self
            .pair_loop_guard
            .record_and_check(&facts, &self.pair_loop_config_for(msg.channel_id.as_str()));
        if result.suppressed {
            warn!(
                channel_id = %msg.channel_id.as_str(),
                conversation_id = %msg.conversation_id.as_str(),
                sender_id = %msg.sender_id.as_str(),
                retry_after_secs = result.retry_after.map_or(0, |d| d.as_secs()),
                reason = %result.reason.as_deref().unwrap_or(""),
                "pair-loop guard suppressed bot-authored inbound message"
            );
            return false;
        }
        true
    }

    /// Check dedup tracker, returns `true` if message is new (not a duplicate).
    async fn dedup_check(&self, msg: &InboundMessage) -> bool {
        let dedup_key = format!("{}:{}", msg.channel_id.as_str(), msg.id.as_str());
        let mut tracker = self.dedup_tracker.lock().await;
        if !tracker.check_and_record(&dedup_key) {
            warn!(
                "Duplicate message detected and dropped: {} from {}:{}",
                dedup_key,
                msg.channel_id.as_str(),
                msg.sender_id.as_str()
            );
            return false;
        }
        true
    }

    /// Handle a single inbound message
    pub async fn handle_message(&self, msg: InboundMessage) -> Result<(), RoutingError> {
        self.handle_routed_message(msg, None).await
    }

    async fn handle_routed_message(
        &self,
        msg: InboundMessage,
        captured: Option<InboundContext>,
    ) -> Result<(), RoutingError> {
        if let Some(config) = &self.app_config {
            if !config
                .read()
                .await
                .channel_is_enabled(msg.channel_id.as_str())
            {
                return Ok(());
            }
        }
        // Public telecom isolation (contract §3, Task #14): a typed weak public
        // inbound (`MessageMeta::Sms`) branches FIRST — before the approval
        // callback sink, agent/route resolution, link access, session-key and
        // epoch lookup, permission check, owner hooks, activity stamp, HITL,
        // slash parsing, busy lane and durable journal. Only the typed
        // metadata decides — never source channel, metadata strings or custom
        // fields. Ordinary (non-SMS) messages fall through unchanged.
        if let Some(public) = executor::telecom_public_from_message_meta(&msg.metadata) {
            return self.handle_public_telecom(&msg, public).await;
        }

        let channel_id = msg.channel_id.as_str();
        info!(
            "[Router] Handling message from {}:{}",
            channel_id,
            msg.sender_id.as_str()
        );

        // Approval-callback short-circuit: intercept before normal routing.
        // callback query inbound message ids start with CB_MESSAGE_ID_PREFIX
        // (defined in `gateway::channel`) — use the constant, not the literal
        // "cb_", so producers and the router stay in lockstep.
        if msg.id.as_str().starts_with(CB_MESSAGE_ID_PREFIX) {
            if let Some(ref sink) = self.approval_callback_sink {
                let callback = sink.handle_callback(&msg.text, msg.sender_id.as_str());
                if let Some(result) = crate::gateway::i18n::with_delivery_locale(
                    Some(self.resolve_locale().await),
                    callback,
                )
                .await
                {
                    let reply =
                        OutboundMessage::text(msg.conversation_id.as_str(), result.response_text);
                    let _ = self.send_inbound_reply(&msg.channel_id, reply).await;
                    return Ok(());
                }
                // sink returns None → not an approval callback → fall through to
                // normal message flow
            }
        }

        let mut ctx = if let Some(context) = captured {
            crate::memory::dreaming::record_activity();
            context
        } else {
            // Resolve agent ID via multi-tier route bindings with fallback
            let (agent_id, resolved_route) = self
                .resolve_agent_id_async(&msg)
                .await
                .unwrap_or_else(|| (self.default_agent_id.clone(), None));

            // Check link access control
            if let Some(ref registry) = self.agent_registry {
                if let Some(allowed_links) = registry.get_allowed_links(&agent_id).await {
                    if let Err(e) = check_link_access(&allowed_links, channel_id, &agent_id) {
                        warn!("[Router] {}", e);
                        let reply = OutboundMessage::text(
                            msg.conversation_id.as_str(),
                            format!("\u{26d4} {e}"),
                        );
                        let _ = self.send_inbound_reply(&msg.channel_id, reply).await;
                        return Ok(());
                    }
                }
            }

            // Build context with resolved agent
            let ctx = self
                .build_context_with_agent(&msg, &agent_id, resolved_route.as_ref())
                .await?;

            // Check permissions
            match self.check_permission(ctx).await {
                Ok(ctx) => {
                    info!(
                        "[Router] Permission granted for {}:{}",
                        channel_id, ctx.sender_normalized
                    );
                    // A human reached us through a channel — the DreamDaemon idle
                    // sensor's second producer (the first is the gateway's
                    // `build_run_request`). Stamped only on the permission-granted
                    // arm: a stranger the policy refused is not "the user", and a
                    // busy group chat the agent merely lurks in must not starve
                    // nightly maintenance. Guarded by `run_loop::tests::
                    // every_run_producer_declares_whether_a_human_is_at_the_other_end`,
                    // which reads this file because `executor.rs` — the file that
                    // actually builds the RunRequest — declares its stamp lives
                    // here, at the gate.
                    crate::memory::dreaming::record_activity();
                    ctx
                }
                Err(e) => {
                    info!(
                        "[Router] Permission denied for {}:{} — {}",
                        channel_id,
                        msg.sender_id.as_str(),
                        e
                    );
                    return Ok(());
                }
            }
        };
        if super::voice::inbound::has_audio_attachment(&ctx.message) {
            let transcription = async {
                let (config, vault) = (self.app_config.as_ref()?, self.voice_vault.as_ref()?);
                let source = {
                    let cfg = config.read().await;
                    super::voice::inbound::resolve_stt_source(
                        &cfg.generation,
                        vault,
                        cfg.voice_local.vocabulary_hint().as_deref(),
                    )?
                };
                Some(
                    super::voice::inbound::process_inbound_voice(ctx.message.clone(), &source)
                        .await,
                )
            };
            if let Ok(Some(result)) = super::voice::provider::run_voice_work(transcription).await {
                ctx.message = result.message;
                if result.transcribed {
                    ctx.voice_reply_hint = true;
                    ctx.transcribed_input = true;
                }
            }
        }

        // HITL interception: a reply to a pending approval or `ask_user`
        // clarification is resolved here instead of starting a new agent turn.
        let intercepted = self.try_intercept_hitl(&ctx).await;
        // Preserve the observer notification, without sharing interaction replies
        // (including rejected private input) with extension hooks.
        let observer_text = if intercepted { "" } else { &msg.text };
        crate::extension::hooks::fire_global_observer(
            crate::extension::HookEvent::MessageReceived,
            &ctx.session_key.to_key_string(),
            vec![
                ("CHANNEL_ID", channel_id.to_string()),
                ("SENDER_ID", msg.sender_id.as_str().to_string()),
                ("MESSAGE_CHARS", observer_text.chars().count().to_string()),
                ("MESSAGE_PREVIEW", observer_text.chars().take(256).collect()),
            ],
        )
        .await;
        if intercepted {
            return Ok(());
        }

        // Built-in /voice command — direct handler, no LLM needed
        {
            let trimmed = ctx.message.text.trim();
            let lower = trimmed.to_lowercase();
            let stripped = strip_bot_mention(&lower);
            if stripped.starts_with("/voice") {
                let args = stripped.strip_prefix("/voice").unwrap_or("").trim();
                // Strip leading underscore (Telegram may send /voice_on from button callback)
                let args = args.trim_start_matches('_');
                let locale = self.resolve_locale().await.0;
                let (enabled, reply) = match args {
                    "on" | "open" | "开" | "开启" => {
                        (true, aleph_i18n::notifications::voice_enable(locale))
                    }
                    "off" | "close" | "关" | "关闭" => {
                        (false, aleph_i18n::notifications::voice_disable(locale))
                    }
                    "" => {
                        // No args: show inline keyboard with voice sub-commands
                        use super::channel::{InlineButton, InlineKeyboard};
                        let state = self.channel_registry.get_voice_state("default").await;
                        let ch_state = self
                            .channel_registry
                            .get_voice_state(ctx.reply_route.channel_id.as_str())
                            .await;
                        let is_on = state.is_active() || ch_state.is_active();
                        let status = if is_on {
                            aleph_i18n::notifications::voice_on(locale)
                        } else {
                            aleph_i18n::notifications::voice_off(locale)
                        };

                        let mut keyboard = InlineKeyboard::new();
                        keyboard.rows.push(vec![
                            InlineButton {
                                text: aleph_i18n::notifications::voice_on(locale),
                                callback_data: "/voice on".to_string(),
                            },
                            InlineButton {
                                text: aleph_i18n::notifications::voice_off(locale),
                                callback_data: "/voice off".to_string(),
                            },
                            InlineButton {
                                text: aleph_i18n::notifications::voice_status(locale),
                                callback_data: "/voice status".to_string(),
                            },
                        ]);

                        let reply_msg = super::channel::OutboundMessage {
                            conversation_id: ctx.reply_route.conversation_id.clone(),
                            text: aleph_i18n::notifications::voice_mode(locale, &status),
                            attachments: vec![],
                            reply_to: ctx.reply_route.reply_to.clone(),
                            inline_keyboard: Some(keyboard),
                            metadata: Default::default(),
                        };
                        let _ = self
                            .send_inbound_reply(&ctx.reply_route.channel_id, reply_msg)
                            .await;
                        return Ok(());
                    }
                    "status" | "状态" => {
                        // Show current status as text
                        let state = self.channel_registry.get_voice_state("default").await;
                        let ch_state = self
                            .channel_registry
                            .get_voice_state(ctx.reply_route.channel_id.as_str())
                            .await;
                        let is_on = state.is_active() || ch_state.is_active();
                        let provider = state
                            .provider
                            .as_deref()
                            .or(ch_state.provider.as_deref())
                            .unwrap_or("auto");
                        let voice = state
                            .voice
                            .as_deref()
                            .or(ch_state.voice.as_deref())
                            .unwrap_or("default");
                        let status_text = aleph_i18n::notifications::voice_details(
                            locale,
                            &ch_state.consecutive_failures.to_string(),
                            provider,
                            &if is_on {
                                aleph_i18n::notifications::voice_on(locale)
                            } else {
                                aleph_i18n::notifications::voice_off(locale)
                            },
                            voice,
                        );
                        let reply_msg = super::channel::OutboundMessage {
                            conversation_id: ctx.reply_route.conversation_id.clone(),
                            text: status_text,
                            attachments: vec![],
                            reply_to: ctx.reply_route.reply_to.clone(),
                            inline_keyboard: None,
                            metadata: Default::default(),
                        };
                        let _ = self
                            .send_inbound_reply(&ctx.reply_route.channel_id, reply_msg)
                            .await;
                        return Ok(());
                    }
                    _ => (true, aleph_i18n::notifications::voice_enabled(locale)),
                };
                self.channel_registry
                    .update_voice_state("default", |s| {
                        s.enabled = enabled;
                        s.consecutive_failures = 0;
                    })
                    .await;
                // Also set for the specific channel
                self.channel_registry
                    .update_voice_state(ctx.reply_route.channel_id.as_str(), |s| {
                        s.enabled = enabled;
                        s.consecutive_failures = 0;
                    })
                    .await;
                // Send confirmation — as voice if enabling, as text if disabling
                if enabled {
                    // Try voice reply for confirmation
                    if let (Some(ref gen_reg), Some(ref gen_cfg)) =
                        (&self.generation_registry, &self.app_config)
                    {
                        let voice_state = self.channel_registry.get_voice_state("default").await;
                        let cfg = gen_cfg.read().await.generation.clone();
                        let gen_reg = super::handlers::voice::snapshot_generation_registry(gen_reg);
                        if let Some(attachment) = super::voice::outbound::generate_tts(
                            &reply,
                            &voice_state,
                            &gen_reg,
                            &cfg,
                        )
                        .await
                        {
                            let voice_msg = super::channel::OutboundMessage {
                                conversation_id: ctx.reply_route.conversation_id.clone(),
                                text: String::new(),
                                attachments: vec![attachment],
                                reply_to: ctx.reply_route.reply_to.clone(),
                                inline_keyboard: None,
                                metadata: Default::default(),
                            };
                            let _ = self
                                .send_inbound_reply(&ctx.reply_route.channel_id, voice_msg)
                                .await;
                            return Ok(());
                        }
                    }
                }
                // Fallback: text reply
                let reply_msg = super::channel::OutboundMessage {
                    conversation_id: ctx.reply_route.conversation_id.clone(),
                    text: reply.to_string(),
                    attachments: vec![],
                    reply_to: ctx.reply_route.reply_to.clone(),
                    inline_keyboard: None,
                    metadata: Default::default(),
                };
                let _ = self
                    .send_inbound_reply(&ctx.reply_route.channel_id, reply_msg)
                    .await;
                return Ok(());
            }
        }

        // Special-case the inbound-only slash commands before the unified
        // `CommandParser` path: `/stop` / `/abort` (cancel current run) and
        // `/help` (listing). Both are answered by the router itself, matched
        // case-insensitively with the Telegram `@botname` suffix tolerated.
        match classify_special_slash(&ctx.message.text) {
            Some(SpecialSlash::Stop) => {
                return self.handle_stop(&msg, &ctx).await;
            }
            Some(SpecialSlash::Help) => {
                return self.handle_help(&msg).await;
            }
            None => {}
        }

        // A `/btw` side question is an ORDINARY agent turn. This claim exists
        // only to keep it out of the two paths below; it changes nothing about
        // the turn itself.
        //
        // What it must preserve is exactly what makes a side question one:
        //
        // * the text keeps its `/btw` prefix, so `stamp_btw` recognises it (in
        //   `executor.rs` before the busy lane, and again as `execute()`'s
        //   first statement) and sets `btw::BTW_METADATA_KEY` — the metadata
        //   stamp is the only thing that decides the read-only ceiling;
        // * the session key stays the conversation's own, so
        //   `btw::execution_session` has something to derive the persistent
        //   side session from — seeding and retirement both address that
        //   derived key and nothing else.
        //
        // Rewriting either is how this used to fail: an earlier router
        // special case stripped the prefix AND substituted a fresh
        // `SessionKey::ephemeral` uuid, so the stamp never fired (no ceiling)
        // and no derived key existed (no side thread, one unaddressable row
        // per question).
        //
        // It has to be a claim rather than a fall-through, because both paths
        // below would take it and each is wrong in its own way:
        //
        // * the unified interception sends anything the `CommandParser`
        //   resolves through `SLASH_COMMAND_MODE_KEY` into the engine's slash
        //   fast path, which dispatches on the raw tool registry and therefore
        //   never builds the `ScopedToolService` the ceiling lives in;
        // * anything it does NOT resolve reaches `try_send_unknown_command_help`,
        //   which answers "did you mean …?" and returns without running the
        //   agent whenever the registry happens to hold a near-match to `btw`.
        //
        // The second is why "just let it fall through" is not equivalent to
        // this: it would make channel `/btw` work or not according to today's
        // tool list.
        //
        // `BtwTurn::resolve` is the one resolver every surface shares (case
        // and `@botname` handled there, bare `/btw` rejected there) — this is
        // not a second predicate.
        if crate::gateway::btw::BtwTurn::resolve(&ctx.message.text).is_some() {
            return self.execute_for_context(&ctx).await;
        }

        // Unified slash command interception
        if ctx.message.text.trim().starts_with('/') {
            let slash_text = strip_bot_mention(ctx.message.text.trim());
            let slash_text = slash_text.as_str();

            // Try unified command resolution first (async, all sources)
            if let Some(ref parser) = self.command_parser {
                if let Some(parsed) = parser.parse_in_workspace(slash_text, None).await {
                    // Slash-command access tiering — backward-compat: empty
                    // `allow_admin_from` keeps gating OFF for that scope.
                    // Must run BEFORE the special-cased dispatches below:
                    // /groupchat and /new used to early-return ahead of this
                    // check, so a configured gate silently never applied to
                    // them.
                    if let Some(cfg) = self.policy_for_context(&ctx) {
                        let decision = cfg.slash_command_gate(
                            &ctx.sender_normalized,
                            &parsed.command_name,
                            ctx.message.is_group,
                        );
                        if decision.gating_enabled && !decision.allowed {
                            warn!(
                                channel = %ctx.message.channel_id.as_str(),
                                sender = %ctx.sender_normalized,
                                command = %parsed.command_name,
                                is_group = ctx.message.is_group,
                                "[Router] Slash command blocked by access policy"
                            );
                            let reply = OutboundMessage {
                                conversation_id: msg.conversation_id.clone(),
                                text: format!(
                                    "/{} is not enabled for your account in this chat.",
                                    parsed.command_name
                                ),
                                attachments: Vec::new(),
                                reply_to: Some(msg.id.clone()),
                                inline_keyboard: None,
                                metadata: Default::default(),
                            };
                            let _ = self.send_inbound_reply(&msg.channel_id, reply).await;
                            return Ok(());
                        }
                    }
                    if matches!(parsed.context, crate::command::CommandContext::Disabled) {
                        let reply = OutboundMessage::text(
                            msg.conversation_id.as_str(),
                            aleph_i18n::notifications::command_disabled(
                                self.resolve_locale().await.0,
                                &parsed.command_name,
                            ),
                        );
                        let _ = self.send_inbound_reply(&msg.channel_id, reply).await;
                        return Ok(());
                    }
                    if parsed.command_name == "groupchat" {
                        // Use ctx.message (post-STT): a voice /groupchat message
                        // must dispatch the transcribed text, not the placeholder.
                        return self.handle_groupchat_command(&ctx.message).await;
                    }
                    if parsed.command_name == "session_new" || parsed.command_name == "new" {
                        return self.handle_new_session(&msg, &ctx).await;
                    }
                    // Use the rich serializer so Skill / MCP fields
                    // (allowed_tools, server_name) are preserved in the mode
                    // JSON instead of being lossily collapsed to
                    // `direct_tool`.
                    if let Some(mode_json) =
                        crate::gateway::inbound_router::command_handler::serialize_parsed_command(
                            &parsed,
                        )
                    {
                        info!(
                            "[Router] Slash command resolved: source=unified, name={}",
                            ctx.message.text.split_whitespace().next().unwrap_or("")
                        );
                        self.execute_for_context_with_metadata(&ctx, mode_json)
                            .await?;
                        return Ok(());
                    }
                } else {
                    // Command not resolved — check if it's a namespace-only command.
                    // e.g. "/session" when tools like "session_new", "session_list" exist.
                    let namespace = slash_text
                        .trim_start_matches('/')
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .split('@') // Strip @botname suffix
                        .next()
                        .unwrap_or("");
                    // Skip namespace check for shorthand aliases — these are resolved
                    // by the fast-path (e.g. /image → image_generate). Reads the
                    // single alias source (`tool_metadata::aliases`) via
                    // `is_shorthand_alias` instead of a hardcoded copy here.
                    let is_shorthand =
                        crate::gateway::execution_engine::is_shorthand_alias(namespace);
                    if !namespace.is_empty() && !is_shorthand {
                        let registry = parser.tool_registry();
                        if registry.is_namespace(namespace).await {
                            let children = registry.list_namespace_children(namespace).await;
                            if !children.is_empty() {
                                info!(
                                    "[Router] Namespace command /{} — sending inline keyboard with {} children",
                                    namespace,
                                    children.len()
                                );
                                let keyboard = self.build_namespace_keyboard(namespace, &children);
                                let reply = OutboundMessage {
                                    conversation_id: msg.conversation_id.clone(),
                                    text: aleph_i18n::notifications::namespace(
                                        self.resolve_locale().await.0,
                                        &namespace,
                                    ),
                                    attachments: Vec::new(),
                                    reply_to: Some(msg.id.clone()),
                                    inline_keyboard: Some(keyboard),
                                    metadata: Default::default(),
                                };
                                if let Err(e) =
                                    self.send_inbound_reply(&msg.channel_id, reply).await
                                {
                                    error!("[Router] Failed to send namespace keyboard: {}", e);
                                }
                                return Ok(());
                            }
                        }

                        let skill_allowed = self
                            .channel_policy
                            .get(ctx.message.channel_id.as_str())
                            .is_none_or(|policy| {
                                let decision = policy.slash_command_gate(
                                    &ctx.sender_normalized,
                                    namespace,
                                    ctx.message.is_group,
                                );
                                !decision.gating_enabled || decision.allowed
                            });
                        if skill_allowed && ctx.session_key.is_interactive() {
                            let workspace = ctx.workspace.clone().or_else(|| {
                                self.channel_policy
                                    .get(ctx.message.channel_id.as_str())
                                    .and_then(|policy| policy.resolved_default_workspace())
                            });
                            if let Some(mode_json) = parser
                                .resolve_provider_skill(
                                    slash_text,
                                    workspace.as_deref(),
                                    ctx.session_key.agent_id(),
                                )
                                .await
                                .as_ref()
                                .and_then(serialize_parsed_command)
                            {
                                return self
                                    .execute_for_context_with_metadata(&ctx, mode_json)
                                    .await;
                            }
                        }

                        // Last-mile suggestion: surface near-matches before
                        // falling through to the agent. Avoids the "silent
                        // typo" footgun where /seasion_new is passed to the
                        // model as plain text. Only handles namespace-like
                        // tokens (not shorthand) — and is_shorthand list
                        // above already short-circuited those.
                        if self.try_send_unknown_command_help(&msg, namespace).await {
                            return Ok(());
                        }
                    }
                }
            }

            // Fallback: /groupchat without unified registry
            if slash_text.starts_with("/groupchat") && self.group_chat_orch.is_some() {
                return self.handle_groupchat_command(&ctx.message).await;
            }

            // Fallback: /new or /session new without unified registry
            let trimmed = slash_text.trim();
            if trimmed == "/new" || trimmed == "/session new" {
                return self.handle_new_session(&msg, &ctx).await;
            }
        }

        // Group chat: check for active sessions
        if self.group_chat_orch.is_some() {
            if let Some(handled) = self.try_handle_group_chat(&ctx.message).await {
                match handled {
                    Ok(()) => return Ok(()),
                    Err(e) => {
                        let error_msg = OutboundMessage::text(
                            msg.conversation_id.as_str(),
                            aleph_i18n::notifications::group_error(
                                self.resolve_locale().await.0,
                                &e.to_string(),
                            ),
                        );
                        let _ = self.send_inbound_reply(&msg.channel_id, error_msg).await;
                        return Ok(());
                    }
                }
            }
        }

        // Execute the agent for this context
        self.execute_for_context(&ctx).await?;

        Ok(())
    }

    /// Intercept a reply to a pending HITL interaction (tool/sandbox approval
    /// or an `ask_user` clarification) before it would start a new agent turn.
    ///
    /// Returns `true` if the message was consumed as an interaction reply.
    async fn try_intercept_hitl(&self, ctx: &InboundContext) -> bool {
        let session_key = ctx.session_key.to_string();
        let raw = strip_bot_mention(ctx.message.text.trim());
        let lower = raw.trim().to_lowercase();

        // Approval reply: `/approve [n] [once|session|always]` or
        // `/deny [n] [reason…]`. A bare `/approve` (or any unrecognized
        // suffix) stays the least-privilege `AllowOnce`; `session` widens the
        // grant to the rest of the session. `always` asks for the persistent
        // tier and is honoured only when THAT card was raised offering it
        // (`exec::allowed_decisions::for_confirm_gate`); otherwise the manager
        // narrows it to a session grant, and the reply below echoes whichever
        // one the user actually got. The optional 1-based index picks a
        // specific card when several pend concurrently (approval-gated calls
        // may share a parallel batch); a bare reply then resolves NOTHING and
        // the manager hands back the numbered listing instead of
        // FIFO-guessing which command the user actually read. Free text after
        // `/deny` is the human's reason, relayed verbatim to the model so it
        // re-plans on the actual objection instead of a bare "denied"
        // (hermes parity).
        let is_approve = lower == "/approve" || lower.starts_with("/approve ");
        let is_deny = lower == "/deny" || lower.starts_with("/deny ");
        if is_approve || is_deny {
            if let Some(ref mgr) = self.exec_approval_manager {
                use crate::exec::manager::SessionResolveOutcome;
                use crate::exec::socket::ApprovalDecisionType;
                let prefix = if is_approve { "/approve" } else { "/deny" };
                let rest = lower.strip_prefix(prefix).unwrap_or("").trim();
                let mut index: Option<usize> = None;
                let mut grant: Option<&str> = None;
                let mut malformed = false;
                for tok in rest.split_whitespace() {
                    if index.is_none() && tok.bytes().all(|b| b.is_ascii_digit()) {
                        // An unparseable (overflow) index must NOT silently
                        // degrade to a bare approve — clamp out-of-range so it
                        // resolves nothing and re-lists instead.
                        index = Some(tok.parse().unwrap_or(usize::MAX));
                    } else if grant.is_none() && matches!(tok, "once" | "session" | "always") {
                        grant = Some(tok);
                    } else {
                        // Any unrecognized token demotes the grant to the
                        // least-privilege AllowOnce (old exact-match parity:
                        // "please session" never widened the grant).
                        malformed = true;
                    }
                }
                let decision = if is_approve {
                    match (malformed, grant) {
                        (false, Some("session")) => ApprovalDecisionType::AllowSession,
                        (false, Some("always")) => ApprovalDecisionType::AllowAlways,
                        _ => ApprovalDecisionType::AllowOnce,
                    }
                } else {
                    ApprovalDecisionType::Deny
                };
                // Reason from the ORIGINAL (un-lowercased) text — the model
                // should read the user's words, not a case-folded copy. The
                // `/deny` prefix region is ASCII (the `starts_with` above
                // matched its lowercase form), so slicing 5 bytes is safe.
                let deny_reason = if is_deny {
                    raw.trim()
                        .get("/deny".len()..)
                        .map(str::trim)
                        .filter(|r| !r.is_empty())
                        .map(String::from)
                } else {
                    None
                };
                // Reply with the EFFECTIVE decision — the manager narrows an
                // `always` to a session grant unless THAT card offered the
                // persistent tier, so the echo is the only place the user
                // learns which one they actually got — and echo WHAT was
                // resolved, closing the read-what-you-approve loop.
                let fallback = self.resolve_locale().await;
                let (outcome, snapshot) = mgr.resolve_for_session_with_locale(
                    &session_key,
                    index,
                    decision,
                    Some(ctx.message.sender_id.as_str().to_string()),
                    deny_reason,
                );
                let locale = snapshot.unwrap_or(fallback).0;
                let reply = match outcome {
                    SessionResolveOutcome::Resolved {
                        decision: ApprovalDecisionType::AllowOnce,
                        summary,
                    } => aleph_i18n::notifications::approval_once(locale, &summary),
                    SessionResolveOutcome::Resolved {
                        decision:
                            ApprovalDecisionType::AllowSession | ApprovalDecisionType::AllowAlways,
                        summary,
                    } => aleph_i18n::notifications::approval_session(locale, &summary),
                    SessionResolveOutcome::Resolved {
                        decision: ApprovalDecisionType::Deny,
                        summary,
                    } => aleph_i18n::notifications::approval_denied(locale, &summary),
                    SessionResolveOutcome::NothingPending => {
                        aleph_i18n::notifications::approval_none(locale)
                    }
                    SessionResolveOutcome::Ambiguous(cards) => {
                        let mut msg = aleph_i18n::notifications::approval_many(locale);
                        for (n, line) in cards {
                            use std::fmt::Write as _;
                            let _ = write!(msg, "\n{n}. {line}");
                        }
                        msg
                    }
                };
                let _ = self
                    .send_inbound_reply(
                        &ctx.reply_route.channel_id,
                        OutboundMessage::text(ctx.reply_route.conversation_id.as_str(), reply),
                    )
                    .await;
            }
            // `/approve` and `/deny` are always consumed here — never forwarded
            // to the agent loop.
            return true;
        }

        use crate::clarification::render::{parse_button_callback, CLARIFICATION_BUTTON_PREFIX};
        use crate::clarification::session::ChannelReplyDisposition;
        use crate::clarification::ResolveOutcome;
        use crate::gateway::i18n::Msg;

        // Reserve the namespace even for old or malformed buttons. Only a
        // callback envelope can exercise an indexed selection.
        if raw.starts_with(CLARIFICATION_BUTTON_PREFIX) {
            if ctx.message.id.as_str().starts_with(CB_MESSAGE_ID_PREFIX) {
                if let (Some(mgr), Some(button)) =
                    (&self.clarification_manager, parse_button_callback(&raw))
                {
                    let outcome = crate::clarification::session::REPLY_AUTHOR
                        .scope(
                            ctx.sender_user_id
                                .clone()
                                .filter(|_| !ctx.message.is_bot_authored()),
                            mgr.resolve_channel_button(&session_key, button),
                        )
                        .await;
                    self.deliver_next_question(ctx, outcome).await;
                }
            }
            return true;
        }

        if let Some(command) = classify_clarification_command(&ctx.message.text) {
            let status = match (command, &self.clarification_manager) {
                (ClarificationCommand::Show, Some(mgr)) => {
                    if let Some(question) = mgr.pending_channel_question(&session_key).await {
                        self.send_channel_question(ctx, question).await;
                        return true;
                    }
                    Msg::ClarifyNoChannelQuestion
                }
                (ClarificationCommand::Cancel, Some(mgr)) => {
                    match mgr.cancel_channel_question(&session_key).await {
                        ResolveOutcome::Cancelled => Msg::ClarifyCancelled,
                        _ => Msg::ClarifyNoChannelQuestion,
                    }
                }
                (_, None) => Msg::ClarifyNoChannelQuestion,
            };
            self.send_clarification_notice(ctx, status).await;
            return true;
        }

        // Any slash command must reach its dedicated handler below, never be
        // swallowed as a clarification answer — otherwise a pending `ask_user`
        // breaks the documented "always stoppable" escape hatch and eats
        // `/help`, `/model`, `/sessions`, and every command the old fixed
        // whitelist (`/stop /new /voice …`) forgot to list. A message is a
        // command when its first whitespace-delimited token is `/<name>` with
        // no embedded slash, so `/model claude` and `/stop` bypass while a
        // path-like free-text answer (`/etc/hosts`, `/usr/local/bin`) is still
        // taken as the answer. Mirrors hermes / openclaw, which treat
        // slash-prefixed input as commands; the no-inner-slash rule is what
        // keeps a genuine path answer from being misread as a command.
        let is_slash_command = raw
            .split_whitespace()
            .next()
            .and_then(|first| first.strip_prefix('/'))
            .is_some_and(|name| !name.is_empty() && !name.contains('/'));
        if is_slash_command {
            return false;
        }

        if let Some(ref mgr) = self.clarification_manager {
            match crate::clarification::session::REPLY_AUTHOR
                .scope(
                    ctx.sender_user_id
                        .clone()
                        .filter(|_| !ctx.message.is_bot_authored()),
                    mgr.resolve_channel_text(&session_key, &raw),
                )
                .await
            {
                ChannelReplyDisposition::PrivateQuestion => {
                    self.send_clarification_notice(ctx, Msg::ClarifyPrivateChannelReply)
                        .await;
                    return true;
                }
                ChannelReplyDisposition::Resolved(outcome) if outcome.consumed() => {
                    self.deliver_next_question(ctx, outcome).await;
                    return true;
                }
                _ => {}
            }
        }

        // Workflow clarify reply: a paused `clarify` step for this session is
        // completed with the answer, unblocking its dependents on the next tick.
        if let Some(ref store) = self.workflow_clarify_store {
            if self
                .try_resolve_workflow_clarify(
                    store.as_ref(),
                    &session_key,
                    &ctx.message.text,
                    Some(ctx),
                )
                .await
            {
                info!("[Router] Routed reply to workflow clarify step for {session_key}");
                return true;
            }
        }

        false
    }

    /// Deliver the next question of a multi-question clarification, if the
    /// answer just recorded left one outstanding.
    ///
    /// The manager cannot do this itself: it holds no transport, and the right
    /// transport is by definition the one the answer arrived on. A send failure
    /// is logged, not surfaced — the clarification stays parked, and
    /// `clarification.pending` (plus the `AskUser` frame the manager published
    /// on advance) still reaches any attached rich client.
    async fn deliver_next_question(
        &self,
        ctx: &InboundContext,
        outcome: crate::clarification::ResolveOutcome,
    ) {
        use crate::clarification::ResolveOutcome;
        if let ResolveOutcome::More {
            next: Some(next), ..
        } = outcome
        {
            self.send_channel_question(ctx, *next).await;
        }
    }

    async fn send_clarification_notice(
        &self,
        ctx: &InboundContext,
        status: crate::gateway::i18n::Msg<'_>,
    ) {
        self.send_channel_question(
            ctx,
            crate::clarification::render::RenderedQuestion {
                text: crate::gateway::i18n::t_ui(status),
                keyboard: None,
            },
        )
        .await;
    }

    async fn send_channel_question(
        &self,
        ctx: &InboundContext,
        question: crate::clarification::render::RenderedQuestion,
    ) {
        let mut message =
            OutboundMessage::text(ctx.reply_route.conversation_id.as_str(), question.text);
        message.inline_keyboard = question.keyboard;
        if let Err(e) = self
            .send_inbound_reply(&ctx.reply_route.channel_id, message)
            .await
        {
            warn!(error = %e, "[Router] failed to send clarification message");
        }
    }

    async fn session_questions(
        &self,
        store: &dyn crate::tasks::coordination::CoordTaskStore,
        root: &str,
        ctx: &InboundContext,
    ) -> Vec<crate::tasks::coordination::CoordTask> {
        let (Some(sessions), Some(sender)) = (&self.session_store, ctx.sender_user_id.as_deref())
        else {
            return Vec::new();
        };
        if !ctx.is_authorized
            || sender.is_empty()
            || !ctx.session_key.is_interactive()
            || ctx.session_key.to_key_string() != root
        {
            return Vec::new();
        }
        // Permission checking resolved an active linked user. Recheck current
        // visibility and bind the reply to the original session incarnation.
        let Ok(Some(session)) = sessions.get_metadata(&ctx.session_key).await else {
            return Vec::new();
        };
        if session.key != root
            || session.parent_session_key.is_some()
            || !crate::gateway::visibility::session_visible_to(&session, sender)
        {
            return Vec::new();
        }
        let scope = session
            .scope_id
            .unwrap_or_else(|| crate::scope::ScopeId::Personal(sender.to_owned()).render());
        store
            .scoped_workflow_questions(root, sender, &scope, session.created_at)
            .await
            .unwrap_or_else(|error| {
                warn!(%error, "[Router] workflow clarification lookup failed");
                Vec::new()
            })
    }

    /// Complete a paused workflow `clarify` step for `session_key` from the
    /// user's `reply`, if one is awaiting. Returns `true` when a step was
    /// resolved.
    ///
    /// The `coord_task` row is the awaiting record (durable across restart), so
    /// this is a stateless lookup: find the paused clarify task whose stored
    /// `session_key` matches, interpret the reply against its question/choices
    /// exactly as `ask_user` does, write the answer into the task's `result`,
    /// and mark it `Completed`. The dispatcher's handoff context then feeds that
    /// answer into the downstream steps.
    async fn try_resolve_workflow_clarify(
        &self,
        store: &dyn crate::tasks::coordination::CoordTaskStore,
        session_key: &str,
        reply: &str,
        context: Option<&InboundContext>,
    ) -> bool {
        use crate::tasks::coordination::{
            CoordTaskFilter, CoordTaskStatus, CoordTaskUpdate, TaskScope,
        };
        use crate::workflow::clarify::ClarifyTaskMeta;

        if session_key.is_empty() {
            return false;
        }
        let mut paused = match store
            .list_team_tasks(CoordTaskFilter {
                status: Some(CoordTaskStatus::Paused),
                ..Default::default()
            })
            .await
        {
            Ok(tasks) => tasks,
            Err(e) => {
                warn!(error = %e, "[Router] workflow clarify: list_tasks failed");
                Vec::new()
            }
        };
        paused.retain(|task| matches!(task.scope, TaskScope::Team { .. }));
        if let Some(ctx) = context {
            paused.extend(self.session_questions(store, session_key, ctx).await);
        }

        // Collect ALL candidates before choosing one. `list_tasks` orders by
        // (priority, created_at seconds), so taking the first match hands the
        // reply to the OLDEST parked question for this session — while the
        // user is answering the one they saw last. With two clarify steps in
        // one parallel layer (or two concurrent runs in one conversation)
        // both created in the same second, the winner was whatever order
        // SQLite happened to return, and both steps completed with each
        // other's answers, silently. Criterion 12: the ordering that decides
        // which question an answer belongs to must derive from the ordering
        // that decided which question was ASKED — the delivery stamp.
        let mut candidates: Vec<(crate::tasks::coordination::CoordTask, ClarifyTaskMeta)> =
            Vec::new();
        for task in paused {
            let Some(meta) = ClarifyTaskMeta::from_metadata(&task.metadata) else {
                continue;
            };
            if meta.session_key != session_key {
                continue;
            }
            match &task.scope {
                TaskScope::Workflow { root, .. } => {
                    let Some(ctx) = context else { continue };
                    if root != session_key
                        || !crate::workflow::clarify::awaiting_reply(&task)
                        || meta.channel_id != ctx.reply_route.channel_id.as_str()
                        || meta.conversation_id != ctx.reply_route.conversation_id.as_str()
                    {
                        continue;
                    }
                }
                TaskScope::Team { .. } => {}
                _ => continue,
            }
            // A question mid-delivery (or crash-stranded before delivery)
            // must not consume a reply: the dispatcher stamps
            // `clarify_delivery_pending` at park time and swaps it for
            // `clarify_delivered_at` after the confirmed send. Skipping ONLY
            // pending-stamped rows (rather than requiring the delivered
            // stamp) keeps rows parked by pre-marker daemon versions — whose
            // questions were already delivered — answerable across an
            // upgrade, and leaves manually-paused marker-less rows on their
            // long-standing consume-on-reply behaviour.
            if crate::workflow::clarify::clarify_delivery_pending_at(&task.metadata).is_some() {
                continue;
            }
            candidates.push((task, meta));
        }

        // More than one question is standing in front of this user, and the
        // reply names none of them. Say so — the answer is about to be
        // attributed, and an attribution nobody can audit is how both steps
        // ended up completed with each other's answers. Parsing the reply for
        // a step id would be reading natural language with code (P8); the
        // stamp is the evidence, so the choice below still stands, it is just
        // no longer silent.
        let delivered = candidates
            .iter()
            .filter(|(t, _)| crate::workflow::clarify::clarify_delivered(&t.metadata))
            .count();
        if delivered > 1 {
            warn!(
                session_key,
                delivered,
                "[Router] workflow clarify: several delivered questions are parked for this \
                 session — answering the most recently delivered one"
            );
        }

        // The question delivered LAST is the one the user is looking at.
        // Ties fall back to creation order and then the id, so the choice is
        // deterministic rather than "whatever SQLite returned first"; a row
        // with no delivery stamp (pre-marker daemon version, or an operator's
        // manual pause) sorts oldest and is only chosen when nothing else is
        // standing.
        let Some((task, meta)) = candidates.into_iter().max_by(|(a, _), (b, _)| {
            let key = |t: &crate::tasks::coordination::CoordTask| {
                (
                    crate::workflow::clarify::clarify_delivered_at(&t.metadata).unwrap_or(0),
                    t.created_at,
                    t.id.clone(),
                )
            };
            key(a).cmp(&key(b))
        }) else {
            return false;
        };

        // Interpret number / label / free-text exactly like `ask_user`.
        let request = meta.build_request();
        let first = request
            .first()
            .expect("a ClarificationRequest built by a constructor is never empty");
        let answer = crate::clarification::session::interpret_reply(first, reply).value;
        match store
            .update_task_if_current(
                &task,
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::Completed),
                    result: Some(answer),
                    ..Default::default()
                },
            )
            .await
        {
            Ok(Some(_)) => {}
            Ok(None) => return false,
            Err(e) => {
                warn!(task_id = %task.id, error = %e, "[Router] workflow clarify: complete failed");
                return false;
            }
        }
        if let Some(ref signal) = self.dispatch_signal {
            signal.notify_one();
        }
        true
    }

    /// Build an inline keyboard for namespace sub-commands.
    ///
    /// Each child tool becomes a button. The callback data is the full
    /// slash command (e.g. "/session new") so that callback handling can
    /// route it through the normal message pipeline.
    fn build_namespace_keyboard(
        &self,
        namespace: &str,
        children: &[crate::tool_metadata::UnifiedTool],
    ) -> super::channel::InlineKeyboard {
        use super::channel::{InlineButton, InlineKeyboard};

        let prefix = format!("{namespace}_");
        // Build buttons: 2 per row for compact layout
        let buttons: Vec<InlineButton> = children
            .iter()
            .map(|tool| {
                let sub_name = tool.name.strip_prefix(&prefix).unwrap_or(&tool.name);
                let display = sub_name.to_string();
                // Callback data: "/namespace sub" format for re-injection
                let callback = format!("/{namespace} {sub_name}");
                InlineButton {
                    text: display,
                    callback_data: callback,
                }
            })
            .collect();

        let mut keyboard = InlineKeyboard::new();
        for chunk in buttons.chunks(2) {
            keyboard.rows.push(chunk.to_vec());
        }
        keyboard
    }
}

fn compatible_bound_replies(left: &IngressReceipt, right: &IngressReceipt) -> bool {
    let (BoundRoute::Authorized(a), BoundRoute::Authorized(b)) =
        (left.route.as_ref(), right.route.as_ref())
    else {
        return false;
    };
    left.is_live()
        && right.is_live()
        && left.authority == right.authority
        && Arc::ptr_eq(&left.policy, &right.policy)
        && left.observation.same_registration(&right.observation)
        && a.session_key == b.session_key
        && a.workspace == b.workspace
        && a.reply_route.channel_id == b.reply_route.channel_id
        && a.reply_route.conversation_id == b.reply_route.conversation_id
        && a.reply_route.reply_to == b.reply_route.reply_to
        && a.sender_user_id == b.sender_user_id
        && a.sender_normalized == b.sender_normalized
        && a.is_mentioned == b.is_mentioned
        && a.message.is_group == b.message.is_group
}

pub(crate) fn current_ingress_receipt() -> Option<IngressReceipt> {
    BOUND_REPLY.try_with(Clone::clone).ok()
}

pub(crate) async fn with_ingress_receipt<T>(
    receipt: Option<IngressReceipt>,
    work: impl std::future::Future<Output = T>,
) -> T {
    match receipt {
        Some(receipt) => BOUND_REPLY.scope(receipt, work).await,
        None => work.await,
    }
}

pub(crate) async fn send_with_ingress_receipt(
    registry: &ChannelRegistry,
    channel_id: &super::channel::ChannelId,
    message: OutboundMessage,
    receipt: Option<IngressReceipt>,
) -> super::channel::ChannelResult<super::channel::SendResult> {
    let Some(receipt) = receipt else {
        return registry.send(channel_id, message).await;
    };
    registry
        .send_receipt_reported(
            channel_id,
            message,
            receipt,
            super::channel_registry::BoundSendMode::Ordinary,
        )
        .await
        .result
}

fn log_worker_exit(joined: Option<Result<(), tokio::task::JoinError>>) {
    if let Some(Err(error)) = joined {
        error!(%error, "Inbound message worker failed");
    }
}

#[cfg(test)]
mod tests {
    mod workflow_clarify;

    use super::*;
    use crate::gateway::channel::{ChannelId, ConversationId, MessageId, UserId};
    use crate::gateway::inbound_router::approval_callback::{
        ApprovalCallbackResult, ApprovalCallbackSink,
    };
    use crate::gateway::pairing_store::SqlitePairingStore;
    use crate::gateway::routing_config::DmScope;

    #[tokio::test]
    async fn cold_telegram_account_overlay_preserves_shared_slash_policy() {
        use crate::gateway::channel_policy::parse_channel_activation_policy;
        use crate::gateway::inbound_context::{InboundContext, ReplyRoute};
        use crate::gateway::interfaces::telegram::{
            config::parse_activation_config, TelegramChannel,
        };
        use crate::routing::session_key::SessionKey;
        use serde_json::json;

        let config = json!({
            "enabled": false,
            "accounts": [
                {"id": "silent", "bot_token": "111:fixture", "dm_policy": "disabled"},
                {"id": "talk", "bot_token": "222:fixture", "dm_policy": "open"}
            ],
            "allow_admin_from": ["7"],
            "tool_permissions": {"overrides": {"bash": "deny"}}
        });
        let (policy, pair_loop) =
            parse_channel_activation_policy("telegram", &config, &config).unwrap();
        let projection = Arc::new(ChannelPolicyProjection::default());
        projection.set_activation("telegram-cold", policy, pair_loop);
        let registry = Arc::new(ChannelRegistry::new());
        registry
            .register(Box::new(TelegramChannel::new(
                "telegram-cold",
                parse_activation_config(config).unwrap(),
            )))
            .await;
        let router = InboundMessageRouter::new(
            registry,
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_channel_policy(projection);
        for (account, allowed) in [("silent", false), ("talk", true)] {
            let mut message = cb_message();
            message.channel_id = ChannelId::new("telegram-cold");
            message.conversation_id = ConversationId::new("42");
            message.sender_id = UserId::new("42");
            message.is_group = false;
            message.text = "/new".into();
            message.raw = Some(json!({"_aleph_telegram_account": account}));
            let route =
                ReplyRoute::new(message.channel_id.clone(), message.conversation_id.clone());
            let result = router
                .check_permission(InboundContext::new(
                    message,
                    route,
                    SessionKey::ephemeral("telegram-cold"),
                ))
                .await;
            assert_eq!(result.is_ok(), allowed);
            if let Ok(context) = result {
                let policy = router
                    .channel_policy
                    .get(context.message.channel_id.as_str())
                    .unwrap();
                assert!(
                    !policy
                        .slash_command_gate(context.sender_normalized.as_str(), "/new", false)
                        .allowed
                );
                assert_eq!(
                    policy.tool_permissions.unwrap().overrides["bash"],
                    crate::extension::PermissionAction::Deny,
                );
            }
        }
    }

    #[tokio::test]
    async fn line_policy_bridge_is_enforced_by_core_under_runtime_id() {
        use crate::gateway::inbound_context::{InboundContext, ReplyRoute};
        use crate::gateway::interfaces::line::config::{
            LineConfig, LineDmPolicy as Dm, LineGroupPolicy as Group,
        };
        use crate::routing::session_key::SessionKey;
        for (dm, group, is_group, sender, conversation, allowed) in [
            (Dm::Disabled, Group::Open, false, "42", "G", false),
            (Dm::Open, Group::Disabled, true, "42", "G", false),
            (Dm::Allowlist, Group::Open, false, "42", "G", true),
            (Dm::Allowlist, Group::Open, false, "other", "G", false),
            (Dm::Open, Group::Allowlist, true, "42", "G", true),
            (Dm::Open, Group::Allowlist, true, "42", "other", false),
        ] {
            let config = LineConfig {
                dm_policy: dm,
                group_policy: group,
                allowed_users: vec!["42".into()],
                allowed_groups: vec!["G".into()],
                ..Default::default()
            };
            let mut router = InboundMessageRouter::new(
                Arc::new(ChannelRegistry::new()),
                Arc::new(SqlitePairingStore::in_memory().unwrap()),
                RoutingConfig::default(),
            );
            router.register_channel_config("line-runtime", ChannelConfig::from(&config));
            let mut message = cb_message();
            message.channel_id = ChannelId::new("line-runtime");
            message.sender_id = UserId::new(sender);
            message.conversation_id = ConversationId::new(conversation);
            message.is_group = is_group;
            message.text = "@aleph hello".into();
            let route =
                ReplyRoute::new(message.channel_id.clone(), message.conversation_id.clone());
            let result = router
                .check_permission(InboundContext::new(
                    message,
                    route,
                    SessionKey::ephemeral("line-policy"),
                ))
                .await;
            assert_eq!(
                result.is_ok(),
                allowed,
                "{dm:?} {group:?} {sender} {conversation}: {result:?}"
            );
        }
    }

    #[tokio::test]
    async fn matrix_room_mention_policy_is_owned_by_core() {
        use crate::gateway::inbound_context::{InboundContext, ReplyRoute};
        use crate::gateway::interfaces::matrix::config::{MatrixConfig, MatrixRoomPolicy};
        use crate::routing::session_key::SessionKey;
        for global in [true, false] {
            let mut config = MatrixConfig {
                mention_gating: global,
                ..Default::default()
            };
            config.rooms.insert(
                "!override:h".into(),
                MatrixRoomPolicy {
                    require_mention: Some(!global),
                    allow_bots: None,
                    users: None,
                },
            );
            let mut router = InboundMessageRouter::new(
                Arc::new(ChannelRegistry::new()),
                Arc::new(SqlitePairingStore::in_memory().unwrap()),
                RoutingConfig::default(),
            );
            router.register_channel_config("matrix-runtime", ChannelConfig::from(&config));
            for (room, required) in [("!override:h", !global), ("!other:h", global)] {
                for mentioned in [true, false] {
                    let mut message = cb_message();
                    message.channel_id = ChannelId::new("matrix-runtime");
                    message.conversation_id = ConversationId::new(room);
                    message.is_group = true;
                    message.text = "hello".into();
                    message.metadata = if mentioned {
                        vec![crate::gateway::channel::MessageMeta::AppMention]
                    } else {
                        vec![]
                    };
                    let route = ReplyRoute::new(
                        message.channel_id.clone(),
                        message.conversation_id.clone(),
                    );
                    let result = router
                        .check_permission(InboundContext::new(
                            message,
                            route,
                            SessionKey::ephemeral("matrix-policy"),
                        ))
                        .await;
                    assert_eq!(
                        result.is_ok(),
                        !required || mentioned,
                        "{global} {room} {mentioned}: {result:?}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn telegram_core_permission_uses_producing_account_and_topic_policy() {
        use crate::gateway::inbound_context::{InboundContext, ReplyRoute};
        use crate::gateway::interfaces::telegram::{TelegramChannel, TelegramConfigV2};
        use crate::routing::session_key::SessionKey;
        let config: TelegramConfigV2 = serde_json::from_value(serde_json::json!({
            "accounts": [
                {"id": "first", "bot_token": "1:a", "dm_policy": "disabled"},
                {"id": "second", "bot_token": "2:b", "dm_policy": "allowlist",
                 "allowed_users": [42], "allowed_groups": [-100], "group_policy": "disabled",
                 "groups": [{"id": "group", "chat_id": -100, "topics": [
                     {"id": "allowed", "thread_id": 5, "group_policy": "allowlist"},
                     {"id": "denied", "thread_id": 6, "group_policy": "disabled"}
                 ]}]}
            ]
        }))
        .unwrap();
        let registry = Arc::new(ChannelRegistry::new());
        registry
            .register(Box::new(TelegramChannel::new("telegram", config)))
            .await;
        let router = InboundMessageRouter::new(
            registry,
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        );
        for (account, conversation, is_group, allowed) in [
            (Some("second"), "123", false, true),
            (Some("first"), "123", false, false),
            (Some("second"), "-100:topic:5", true, true),
            (Some("second"), "-100:topic:6", true, false),
            (Some("second"), "-100:5", true, false),
            (Some("unknown"), "123", false, false),
            (None, "123", false, false),
        ] {
            let mut message = cb_message();
            message.sender_id = UserId::new("42");
            message.conversation_id = ConversationId::new(conversation);
            message.is_group = is_group;
            message.raw = account.map(|id| serde_json::json!({"_aleph_telegram_account": id}));
            let route =
                ReplyRoute::new(message.channel_id.clone(), message.conversation_id.clone());
            let ctx = InboundContext::new(message, route, SessionKey::ephemeral("telegram-policy"));
            let result = router.check_permission(ctx).await;
            assert_eq!(
                result.is_ok(),
                allowed,
                "{account:?} {conversation}: {result:?}"
            );
            if let Ok(ctx) = result {
                assert!(ctx.is_authorized);
            }
        }
    }

    #[tokio::test]
    async fn channel_admission_distinguishes_unlinked_inactive_and_failed_lookup() {
        use crate::gateway::inbound_context::{InboundContext, ReplyRoute};
        use crate::gateway::interfaces::telegram::{TelegramChannel, TelegramConfigV2};
        use crate::gateway::security::{
            store::{UserRole, UserStatus},
            SecurityStore,
        };
        use crate::routing::session_key::SessionKey;

        let config: TelegramConfigV2 = serde_json::from_value(serde_json::json!({
            "accounts": [
                {"id": "bot", "bot_token": "1:fixture", "dm_policy": "open"},
                {"id": "paired", "bot_token": "2:fixture", "dm_policy": "pairing"}
            ]
        }))
        .unwrap();
        let registry = Arc::new(ChannelRegistry::new());
        registry
            .register(Box::new(TelegramChannel::new("telegram", config)))
            .await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pairing.db");
        let pairing = Arc::new(SqlitePairingStore::new(&path).unwrap());
        let users = Arc::new(SecurityStore::in_memory().unwrap());
        let router = InboundMessageRouter::new(registry, pairing.clone(), RoutingConfig::default())
            .with_security_store(users.clone());
        let context = |account| {
            let mut message = cb_message();
            message.sender_id = UserId::new("42");
            message.raw = Some(serde_json::json!({"_aleph_telegram_account": account}));
            let route =
                ReplyRoute::new(message.channel_id.clone(), message.conversation_id.clone());
            InboundContext::new(message, route, SessionKey::ephemeral("channel-user"))
        };
        assert!(router
            .check_permission(context("bot"))
            .await
            .unwrap()
            .sender_user_id
            .is_none());

        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(
                "INSERT INTO approved_senders (channel, sender_id, approved_at)
                 VALUES ('telegram', '42', '2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
        assert!(router
            .check_permission(context("paired"))
            .await
            .unwrap()
            .sender_user_id
            .is_none());

        users
            .create_user("u-alice", "Alice", UserRole::Member)
            .unwrap();
        let (code, _) = pairing
            .upsert("telegram", "42", Default::default())
            .await
            .unwrap();
        pairing
            .approve("telegram", &code, Some("u-alice"))
            .await
            .unwrap();
        assert_eq!(
            router
                .check_permission(context("paired"))
                .await
                .unwrap()
                .sender_user_id
                .as_deref(),
            Some("u-alice")
        );
        users
            .update_user("u-alice", None, None, Some(UserStatus::Deactivated))
            .unwrap();
        assert!(matches!(
            router.check_permission(context("bot")).await,
            Err(RoutingError::PermissionDenied(_))
        ));

        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("DROP TABLE approved_senders")
            .unwrap();
        assert!(matches!(
            router.check_permission(context("bot")).await,
            Err(RoutingError::Pairing(_))
        ));
    }

    /// Sink stub — intercepts every callback.
    struct AlwaysIntercept;
    #[async_trait::async_trait]
    impl ApprovalCallbackSink for AlwaysIntercept {
        async fn handle_callback(&self, _d: &str, _u: &str) -> Option<ApprovalCallbackResult> {
            Some(ApprovalCallbackResult {
                resolved: true,
                response_text: "ok".to_string(),
            })
        }
    }

    fn cb_message() -> InboundMessage {
        InboundMessage {
            id: MessageId::new("cb_1"),
            channel_id: ChannelId::new("telegram"),
            conversation_id: ConversationId::new("123"),
            sender_id: UserId::new("u1"),
            sender_name: None,
            text: "approve:rec-1:once".to_string(),
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            reply_to: None,
            is_group: false,
            raw: None,
            metadata: vec![],
        }
    }

    /// `cb_` prefix + injected sink → handle_message intercepts and returns Ok early,
    /// never enters agent resolution (empty registry, send silently fails).
    #[tokio::test]
    async fn cb_message_with_approval_sink_is_intercepted() {
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_approval_callback_sink(Arc::new(AlwaysIntercept));

        assert!(router.handle_message(cb_message()).await.is_ok());
    }

    /// Counts approval-callback sink invocations (owner-state probe).
    struct CountingSink(Arc<std::sync::atomic::AtomicUsize>);
    #[async_trait::async_trait]
    impl ApprovalCallbackSink for CountingSink {
        async fn handle_callback(&self, _d: &str, _u: &str) -> Option<ApprovalCallbackResult> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            None
        }
    }

    fn public_sms_message(id: &str) -> InboundMessage {
        use crate::gateway::telecom::SmsInboundMeta;
        use aleph_protocol::telecom_relay::SmsEncoding;
        let mut msg = cb_message();
        msg.id = MessageId::new(id);
        msg.channel_id = ChannelId::new("sms");
        msg.text = "/stop-not-really hello".to_string();
        msg.metadata = vec![crate::gateway::channel::MessageMeta::Sms(Box::new(
            SmsInboundMeta {
                region: "r".into(),
                binding_ref: "order-test-binding".into(),
                provider_account_id: "a".into(),
                provider_message_id: id.into(),
                envelope_event_id: format!("e-{id}"),
                connection_generation: 1,
                service_address: "+15550001111".into(),
                peer_address: "+15552223333".into(),
                encoding: SmsEncoding::Gsm7,
                segment_count: 1,
                created_at: chrono::Utc::now(),
                expires_at: chrono::Utc::now(),
            },
        ))];
        msg
    }

    fn public_sms_message_from_peer(id: &str, peer: &str) -> InboundMessage {
        let mut msg = public_sms_message(id);
        msg.conversation_id = ConversationId::new(peer);
        msg.sender_id = UserId::new(peer);
        let meta = msg
            .metadata
            .iter_mut()
            .find_map(|m| match m {
                crate::gateway::channel::MessageMeta::Sms(meta) => Some(meta.as_mut()),
                _ => None,
            })
            .expect("public_sms_message attaches typed SMS metadata");
        meta.peer_address = peer.to_string();
        msg
    }

    /// Coalescer isolation: typed public SMS bypasses the coalescer — each one
    /// comes back individually (own id/text/channel/metadata) and nothing is
    /// buffered, so neither tick nor shutdown flush can merge it with anything.
    #[test]
    fn typed_public_sms_bypasses_coalescer_individually() {
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_coalescer(super::super::coalescer::CoalescingConfig {
            debounce_ms: 0,
            ..Default::default()
        });

        let mut stop = public_sms_message("sms-1");
        stop.text = "/stop".to_string();
        let mut other = public_sms_message("sms-2");
        other.text = "hello".to_string();
        // Ordinary (non-SMS) text in the same conversation/sender must not mix.
        let mut ordinary = public_sms_message("ord-1");
        ordinary.metadata = vec![];
        ordinary.text = "ordinary".to_string();

        let out_stop = router.admit_to_coalescer(stop);
        let out_other = router.admit_to_coalescer(other);
        assert_eq!(out_stop.len(), 1);
        assert_eq!(out_stop[0].text, "/stop", "/stop stays recognizable");
        assert_eq!(out_stop[0].id.as_str(), "sms-1");
        assert_eq!(out_stop[0].channel_id.as_str(), "sms");
        assert!(executor::telecom_public_from_message_meta(&out_stop[0].metadata).is_some());
        assert_eq!(out_other.len(), 1);
        assert_eq!(out_other[0].text, "hello");
        assert_eq!(out_other[0].id.as_str(), "sms-2");
        assert!(executor::telecom_public_from_message_meta(&out_other[0].metadata).is_some());

        // Ordinary message is buffered (coalesced path), not bypassed.
        assert!(router.admit_to_coalescer(ordinary).is_empty());
        let coalescer = router.coalescer.as_ref().unwrap();
        let flushed = coalescer.tick();
        assert_eq!(flushed.len(), 1, "only the ordinary message was buffered");
        assert_eq!(flushed[0].text, "ordinary");
        assert!(
            executor::telecom_public_from_message_meta(&flushed[0].metadata).is_none(),
            "no SMS metadata/text leaked into the ordinary merged message"
        );
        assert!(coalescer.flush_all().is_empty());
    }

    /// Ordinary non-SMS coalescing is unchanged: rapid fragments still merge.
    #[test]
    fn ordinary_messages_still_coalesce() {
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_coalescer(super::super::coalescer::CoalescingConfig {
            debounce_ms: 0,
            ..Default::default()
        });
        let mut a = cb_message();
        a.id = MessageId::new("a1");
        a.text = "hello".to_string();
        let mut b = cb_message();
        b.id = MessageId::new("a2");
        b.text = "world".to_string();
        assert!(router.admit_to_coalescer(a).is_empty());
        assert!(router.admit_to_coalescer(b).is_empty());
        let merged = router.coalescer.as_ref().unwrap().tick();
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].text, "hello\nworld");
    }

    /// Source-order guard: the coalescing run-loop push path must go through
    /// `admit_to_coalescer` (the SMS bypass), never call `coalescer.push` raw.
    #[test]
    fn run_loop_routes_through_coalescer_bypass() {
        let src = include_str!("mod.rs");
        let start = src.find("async fn run_loop(").expect("run_loop present");
        let end = src
            .find("fn pair_loop_check(")
            .expect("pair_loop_check present");
        let body = &src[start..end];
        assert!(body.contains("self.admit_to_coalescer(msg)"));
        assert!(!body.contains("coalescer.push("));
    }

    /// Source-order guard: pair-loop admission must happen before public SMS can
    /// branch into `handle_public_telecom`; a suppressed loop message must not
    /// reach owner-state or public-run state at all.
    #[test]
    fn run_loop_pair_guard_precedes_message_handling() {
        let src = include_str!("mod.rs");
        let start = src.find("async fn run_loop(").expect("run_loop present");
        let end = src
            .find("fn pair_loop_check(")
            .expect("pair_loop_check present");
        let body = &src[start..end];
        let first_guard = body
            .find("self.pair_loop_check(&msg)")
            .expect("run_loop calls pair_loop_check");
        let first_handle = body
            .find("router.handle_message")
            .expect("run_loop calls handle_message");
        assert!(
            first_guard < first_handle,
            "pair-loop guard must run before any message handling path"
        );
    }

    /// Task #14: a typed public SMS inbound branches BEFORE any owner-state
    /// operation. Behavior probe: a `cb_`-prefixed SMS id must never reach the
    /// owner approval-callback sink, while the same id without typed SMS meta
    /// (ordinary path) still does.
    #[tokio::test]
    async fn typed_public_sms_never_reaches_owner_callback_sink() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_approval_callback_sink(Arc::new(CountingSink(calls.clone())));

        assert!(router
            .handle_message(public_sms_message("cb_public"))
            .await
            .is_ok());
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "public SMS must branch before the owner callback sink"
        );

        // Ordinary path unchanged: same id, no typed Sms meta → sink consulted.
        let mut ordinary = public_sms_message("cb_ordinary");
        ordinary.metadata = vec![];
        assert!(router.handle_message(ordinary).await.is_ok());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// Task #14 source-order guard: inside `handle_message`, the typed public
    /// branch must textually precede every owner-state operation. Reads this
    /// file because the ordering IS the contract (execution contract §3).
    #[test]
    fn handle_message_branches_public_before_owner_state() {
        let src = include_str!("mod.rs");
        let start = src
            .find("pub async fn handle_message(")
            .expect("handle_message present");
        let body = &src[start..];
        let at = |needle: &str| {
            body.find(needle)
                .unwrap_or_else(|| panic!("`{needle}` not found in handle_message"))
        };
        let branch = at("telecom_public_from_message_meta(&msg.metadata)");
        for owner_op in [
            "CB_MESSAGE_ID_PREFIX",
            "resolve_agent_id_async(",
            "get_allowed_links(",
            "check_link_access(",
            "build_context_with_agent(",
            "check_permission(",
            "record_activity()",
            "try_intercept_hitl(",
        ] {
            assert!(
                branch < at(owner_op),
                "public telecom branch must precede `{owner_op}`"
            );
        }
    }

    /// Two clarify steps parked for ONE session (a parallel layer with two
    /// independent `clarify` steps, or two concurrent runs in one
    /// conversation): the reply answers the question the user saw LAST, not
    /// the oldest row `list_tasks` happens to return first. The two rows here
    /// differ in priority so `list_tasks` order is deterministic and puts the
    /// *earlier-delivered* row first — exactly the row the pre-fix
    /// first-match selection consumed.
    #[tokio::test]
    async fn clarify_reply_completes_the_last_delivered_question() {
        use crate::tasks::coordination::store::SqliteCoordTaskStore;
        use crate::tasks::coordination::{
            CoordTaskStatus, CoordTaskStore, CoordTaskUpdate, NewCoordTask, Priority,
        };
        use crate::workflow::clarify::{
            ClarifyTaskMeta, CLARIFY_DELIVERED_AT_KEY, CLARIFY_META_KEY,
        };

        let store = SqliteCoordTaskStore::new(rusqlite::Connection::open_in_memory().unwrap());
        store.migrate().await.unwrap();

        let clarify_meta = |question: &str, delivered_at: u64| {
            serde_json::json!({
                CLARIFY_META_KEY: ClarifyTaskMeta {
                    question: question.to_string(),
                    choices: vec![],
                    channel_id: "telegram".to_string(),
                    conversation_id: "c1".to_string(),
                    session_key: "sess-1".to_string(),
                }
                .to_value(),
                CLARIFY_DELIVERED_AT_KEY: delivered_at,
            })
        };
        let new_task =
            |subject: &str, priority: Priority, metadata: serde_json::Value| NewCoordTask {
                team_id: Some("t1".to_string()),
                subject: subject.to_string(),
                description: String::new(),
                owner: None,
                priority,
                blocked_by: vec![],
                metadata,
            };

        let asked_first = store
            .create_task(new_task(
                "ask_env",
                Priority::High,
                clarify_meta("which env?", 1_000),
            ))
            .await
            .unwrap();
        let asked_last = store
            .create_task(new_task(
                "ask_scope",
                Priority::Normal,
                clarify_meta("which scope?", 2_000),
            ))
            .await
            .unwrap();
        for id in [&asked_first.id, &asked_last.id] {
            store
                .update_task(
                    id,
                    CoordTaskUpdate {
                        status: Some(CoordTaskStatus::Paused),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
        }

        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        );
        assert!(
            router
                .try_resolve_workflow_clarify(&store, "sess-1", "backend only", None)
                .await
        );

        let last = store.get_task(&asked_last.id).await.unwrap().unwrap();
        assert_eq!(
            last.status,
            CoordTaskStatus::Completed,
            "the question delivered LAST is the one the reply answers"
        );
        assert_eq!(last.result.as_deref(), Some("backend only"));
        let first = store.get_task(&asked_first.id).await.unwrap().unwrap();
        assert_eq!(
            first.status,
            CoordTaskStatus::Paused,
            "the earlier-delivered question must stay parked, not eat this answer"
        );
        assert!(first.result.is_none());
    }

    #[tokio::test]
    async fn addressed_buttons_select_by_index_on_current_cursor() {
        use crate::clarification::{
            ClarificationManager, ClarificationOption, ClarificationQuestion, ClarificationRequest,
        };
        use crate::exec::manager::ExecApprovalManager;
        use crate::gateway::inbound_context::{InboundContext, ReplyRoute};
        use crate::routing::session_key::SessionKey;
        use std::time::Duration;

        let session_key = SessionKey::ephemeral("clarify-cb-test");
        let clarification = Arc::new(ClarificationManager::new());
        let make_question = |id, prompt| {
            ClarificationQuestion::select(
                id,
                prompt,
                vec![
                    ClarificationOption::new("alpha", "2"),
                    ClarificationOption::new("beta", "Beta"),
                ],
            )
        };
        let request = ClarificationRequest::new(vec![
            make_question("q1", "First pick:"),
            make_question("q2", "Second pick:"),
        ])
        .unwrap();
        let (old_request, _old_waiter) = clarification
            .register_with_identity(
                session_key.to_string(),
                request.clone(),
                Duration::from_secs(60),
                "",
            )
            .await;
        let (request_id, mut rx) = clarification
            .register_with_identity(
                session_key.to_string(),
                request,
                Duration::from_secs(60),
                "",
            )
            .await;

        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_hitl(Arc::new(ExecApprovalManager::new()), clarification.clone());

        let msg = InboundMessage {
            id: MessageId::new("cb_clar"),
            channel_id: ChannelId::new("telegram"),
            conversation_id: ConversationId::new("u1"),
            sender_id: UserId::new("u1"),
            sender_name: None,
            text: "clarify:2".to_string(),
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            reply_to: None,
            is_group: false,
            raw: None,
            metadata: vec![],
        };
        let reply_route = ReplyRoute::new(ChannelId::new("telegram"), ConversationId::new("u1"));
        let ctx = InboundContext::new(msg, reply_route, session_key);

        assert!(
            router.try_intercept_hitl(&ctx).await,
            "legacy callback must be swallowed, not forwarded to chat"
        );
        assert_eq!(clarification.list_pending().await[0].answered, 0);

        let request_id = uuid::Uuid::parse_str(&request_id).unwrap().simple();
        let old_request = uuid::Uuid::parse_str(&old_request).unwrap().simple();
        let mut addressed = ctx;
        addressed.message.text = format!("clarify:{old_request}:0:2");
        assert!(router.try_intercept_hitl(&addressed).await);
        assert_eq!(clarification.list_pending().await[0].answered, 0);

        addressed.message.text = format!("clarify:{request_id}:0:2");
        addressed.message.id = MessageId::new("ordinary-message");
        assert!(router.try_intercept_hitl(&addressed).await);
        assert_eq!(clarification.list_pending().await[0].answered, 0);
        addressed.message.id = MessageId::new("cb_current");
        assert!(router.try_intercept_hitl(&addressed).await);
        assert_eq!(clarification.list_pending().await[0].answered, 1);
        assert!(router.try_intercept_hitl(&addressed).await);
        assert_eq!(clarification.list_pending().await[0].answered, 1);

        addressed.message.text = format!("clarify:{request_id}:1:1");
        assert!(router.try_intercept_hitl(&addressed).await);
        let result = rx
            .try_recv()
            .expect("addressed buttons unblock the actual waiter");
        // The first option's numeric label must not steal the second button.
        assert_eq!(result.answers[0].selected_indices, [1]);
        assert_eq!(result.answers[0].value, "beta");
        assert_eq!(result.answers[1].selected_indices, [0]);
        assert_eq!(result.answers[1].value, "alpha");
    }

    /// A `clarify:` callback with nothing pending is still consumed (returns
    /// true) so the raw token never leaks into a fresh agent turn.
    #[tokio::test]
    async fn stale_clarify_callback_is_swallowed() {
        use crate::clarification::ClarificationManager;
        use crate::exec::manager::ExecApprovalManager;
        use crate::gateway::inbound_context::{InboundContext, ReplyRoute};
        use crate::routing::session_key::SessionKey;

        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_hitl(
            Arc::new(ExecApprovalManager::new()),
            Arc::new(ClarificationManager::new()),
        );

        let msg = InboundMessage {
            id: MessageId::new("cb_stale"),
            channel_id: ChannelId::new("telegram"),
            conversation_id: ConversationId::new("u9"),
            sender_id: UserId::new("u9"),
            sender_name: None,
            text: "clarify:1".to_string(),
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            reply_to: None,
            is_group: false,
            raw: None,
            metadata: vec![],
        };
        let reply_route = ReplyRoute::new(ChannelId::new("telegram"), ConversationId::new("u9"));
        let ctx = InboundContext::new(
            msg,
            reply_route,
            SessionKey::ephemeral("stale-clarify-test"),
        );

        assert!(
            router.try_intercept_hitl(&ctx).await,
            "a clarify callback is always consumed, even when nothing is pending"
        );
    }

    #[tokio::test]
    async fn old_or_malformed_callbacks_never_answer_or_become_chat() {
        use crate::clarification::{ClarificationManager, ClarificationRequest};
        use crate::exec::manager::ExecApprovalManager;
        use crate::gateway::inbound_context::{InboundContext, ReplyRoute};
        use crate::routing::session_key::SessionKey;
        use std::time::Duration;

        let session_key = SessionKey::ephemeral("malformed-clarify-test");
        let clarification = Arc::new(ClarificationManager::new());
        let _rx = clarification
            .register(
                session_key.to_string(),
                ClarificationRequest::text("Pick one:"),
                Duration::from_secs(60),
                "",
            )
            .await;

        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_hitl(Arc::new(ExecApprovalManager::new()), clarification.clone());

        let make_ctx = |text: &str| {
            let msg = InboundMessage {
                id: MessageId::new("m-malformed"),
                channel_id: ChannelId::new("telegram"),
                conversation_id: ConversationId::new("u1"),
                sender_id: UserId::new("u1"),
                sender_name: None,
                text: text.to_string(),
                attachments: vec![],
                timestamp: chrono::Utc::now(),
                reply_to: None,
                is_group: false,
                raw: None,
                metadata: vec![],
            };
            let reply_route =
                ReplyRoute::new(ChannelId::new("telegram"), ConversationId::new("u1"));
            InboundContext::new(msg, reply_route, session_key.clone())
        };

        for bad_text in [
            "clarify:abc",
            "clarify:",
            "clarify:0",
            "clarify:  ",
            "clarify:-1",
            "clarify:1",
        ] {
            assert!(
                router.try_intercept_hitl(&make_ctx(bad_text)).await,
                "{bad_text:?} must not be forwarded to chat"
            );
            assert!(
                clarification.has_pending(&session_key.to_string()).await,
                "{bad_text:?} must NOT remove the pending clarification"
            );
        }

        assert!(
            router.try_intercept_hitl(&make_ctx("use staging")).await,
            "ordinary text still resolves the pending clarification"
        );
        assert!(!clarification.has_pending(&session_key.to_string()).await);
    }

    /// F3 — a slash command typed while an `ask_user` is pending must reach its
    /// handler, not be swallowed as the answer. The old fixed whitelist only
    /// covered `/stop /new /voice …`; `/help`, `/model`, `/sessions` fell
    /// through and became free-text replies. A path-like answer (`/etc/hosts`)
    /// must still resolve the clarification.
    #[tokio::test]
    async fn slash_command_is_not_swallowed_by_pending_clarification() {
        use crate::clarification::{ClarificationManager, ClarificationRequest};
        use crate::exec::manager::ExecApprovalManager;
        use crate::gateway::inbound_context::{InboundContext, ReplyRoute};
        use crate::routing::session_key::SessionKey;
        use std::time::Duration;

        let session_key = SessionKey::ephemeral("slash-vs-clarify");
        let clarification = Arc::new(ClarificationManager::new());
        let _rx = clarification
            .register(
                session_key.to_string(),
                ClarificationRequest::text("Which file?"),
                Duration::from_secs(60),
                "",
            )
            .await;

        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_hitl(Arc::new(ExecApprovalManager::new()), clarification.clone());

        let make_ctx = |text: &str| {
            let msg = InboundMessage {
                id: MessageId::new("m-slash"),
                channel_id: ChannelId::new("telegram"),
                conversation_id: ConversationId::new("u1"),
                sender_id: UserId::new("u1"),
                sender_name: None,
                text: text.to_string(),
                attachments: vec![],
                timestamp: chrono::Utc::now(),
                reply_to: None,
                is_group: false,
                raw: None,
                metadata: vec![],
            };
            let reply_route =
                ReplyRoute::new(ChannelId::new("telegram"), ConversationId::new("u1"));
            InboundContext::new(msg, reply_route, session_key.clone())
        };

        // `/help` bypasses HITL (not consumed here) and the clarification stays
        // pending for a genuine answer.
        assert!(
            !router.try_intercept_hitl(&make_ctx("/help")).await,
            "a slash command must not be consumed as a clarification answer"
        );
        assert!(
            clarification.has_pending(&session_key.to_string()).await,
            "the clarification must remain pending after a bypassed slash command"
        );

        // A path-like free-text answer (inner slash → not a command) resolves it.
        assert!(
            router.try_intercept_hitl(&make_ctx("/etc/hosts")).await,
            "a path-like answer must be taken as the clarification reply"
        );
        assert!(
            !clarification.has_pending(&session_key.to_string()).await,
            "the clarification must be resolved by the path answer"
        );
    }

    #[tokio::test]
    async fn question_commands_recover_failed_delivery_without_answering() {
        use crate::clarification::{
            ClarificationManager, ClarificationQuestion, ClarificationRequest,
            ClarificationResultType,
        };
        use crate::gateway::channel::{
            ChannelCapabilities, ChannelInfo, ChannelState, ChannelStatus,
        };
        use crate::gateway::inbound_context::{InboundContext, ReplyRoute};
        use crate::routing::session_key::SessionKey;
        use std::time::Duration;

        let key = SessionKey::ephemeral("question-command-test");
        let clarification = Arc::new(ClarificationManager::new());
        let mut result = clarification
            .register(
                key.to_string(),
                ClarificationRequest::new(vec![
                    ClarificationQuestion::text("q1", "First question?"),
                    ClarificationQuestion::text("q2", "Second question?"),
                ])
                .unwrap(),
                Duration::from_secs(60),
                "",
            )
            .await;
        let channels = Arc::new(ChannelRegistry::new());
        let router = InboundMessageRouter::new(
            channels.clone(),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_hitl(
            Arc::new(crate::exec::manager::ExecApprovalManager::new()),
            clarification.clone(),
        );
        let make_ctx = |text: &str| {
            let msg = InboundMessage {
                id: MessageId::new("question-command"),
                channel_id: ChannelId::new("telegram"),
                conversation_id: ConversationId::new("u1"),
                sender_id: UserId::new("u1"),
                sender_name: None,
                text: text.into(),
                attachments: vec![],
                timestamp: chrono::Utc::now(),
                reply_to: None,
                is_group: false,
                raw: None,
                metadata: vec![],
            };
            let route = ReplyRoute::new(ChannelId::new("telegram"), ConversationId::new("u1"));
            InboundContext::new(msg, route, key.clone())
        };
        // The next send fails against an empty registry; the reply itself advances Q1.
        assert!(
            router
                .try_intercept_hitl(&make_ctx("answer to the first question"))
                .await
        );
        assert_eq!(clarification.list_pending().await[0].answered, 1);

        let (replies, mut reply_rx) = tokio::sync::mpsc::unbounded_channel();
        channels
            .register(Box::new(RecordingReplyChannel {
                info: ChannelInfo {
                    id: ChannelId::new("telegram"),
                    name: "Clarification probe".into(),
                    channel_type: "test".into(),
                    status: ChannelStatus::Connected,
                    capabilities: ChannelCapabilities::default(),
                },
                state: ChannelState::new(8),
                replies,
            }))
            .await;
        assert!(!router.try_intercept_hitl(&make_ctx("/help")).await);
        assert!(!router.try_intercept_hitl(&make_ctx("/stop")).await);
        assert!(router.try_intercept_hitl(&make_ctx("/question")).await);
        let displayed = reply_rx
            .try_recv()
            .expect("redisplay reaches the recovered channel");
        assert!(displayed.text.contains("Second question"));
        assert_eq!(clarification.list_pending().await[0].answered, 1);
        assert!(
            router
                .try_intercept_hitl(&make_ctx("/cancel-question"))
                .await
        );
        let cancelled = result
            .try_recv()
            .expect("cancellation reached the actual waiter");
        assert_eq!(cancelled.result_type, ClarificationResultType::Cancelled);
        assert!(cancelled.answers.is_empty());
        assert!(!clarification.has_pending(&key.to_string()).await);

        let (private_id, mut private_waiter) = clarification
            .register_with_identity(
                key.to_string(),
                ClarificationRequest::new(vec![
                    ClarificationQuestion::text("q1", "Public step"),
                    ClarificationQuestion::text("q2", "Private prompt marker").with_secret(true),
                ])
                .unwrap(),
                Duration::from_secs(60),
                "",
            )
            .await;
        while reply_rx.try_recv().is_ok() {} // Drop the previous request's acknowledgements.
        assert!(
            router
                .try_intercept_hitl(&make_ctx("answer to public step"))
                .await
        );
        let private_id = uuid::Uuid::parse_str(&private_id).unwrap().simple();
        for text in [
            "/question",
            "/cancel-question",
            "Private reply marker",
            &format!("clarify:{private_id}:1:1"),
        ] {
            assert!(
                router.try_intercept_hitl(&make_ctx(text)).await,
                "do not forward {text:?}"
            );
            assert_eq!(clarification.list_pending().await[0].answered, 1);
        }
        while let Ok(message) = reply_rx.try_recv() {
            assert!(!message.text.contains("Private prompt marker"));
            assert!(!message.text.contains("Private reply marker"));
        }
        assert!(matches!(
            private_waiter.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
    }

    /// H1 — a zero-config (no route bindings) group message must resolve to a
    /// `Group` session key, not a `DirectMessage`. Before the fix the fallback
    /// built `SessionKey::peer(...)` → a DM variant with an empty channel,
    /// mistyping the group chat and splitting its history from the
    /// configured-binding path's `SessionKey::group(...)`.
    #[test]
    fn group_message_resolves_to_group_session_key() {
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        );
        let msg = InboundMessage {
            id: MessageId::new("m1"),
            channel_id: ChannelId::new("telegram"),
            conversation_id: ConversationId::new("group-123"),
            sender_id: UserId::new("u1"),
            sender_name: None,
            text: "hello group".to_string(),
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            reply_to: None,
            is_group: true,
            raw: None,
            metadata: vec![],
        };
        let key = router.resolve_session_key_with_agent(&msg, "main");
        assert!(
            matches!(
                &key,
                crate::routing::session_key::SessionKey::Group { channel, peer_id, .. }
                    if channel == "telegram" && peer_id == "group-123"
            ),
            "zero-config group message must resolve to a Group key; got: {key:?}",
        );
    }

    /// Single-user owner: when dm_scope=Main, the zero-config fallback path's DM
    /// must collapse to `agent:<id>:main`, so the same agent's DMs across different
    /// channels share a single Main session.
    #[test]
    fn dm_main_scope_collapses_to_main_session_key() {
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default().with_dm_scope(DmScope::Main),
        );
        let make = |channel: &str| InboundMessage {
            id: MessageId::new("m1"),
            channel_id: ChannelId::new(channel),
            conversation_id: ConversationId::new("dm-conv"),
            sender_id: UserId::new("owner"),
            sender_name: None,
            text: "hi".to_string(),
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            reply_to: None,
            is_group: false,
            raw: None,
            metadata: vec![],
        };
        // Same agent, different channels → same Main key (cross-channel shared).
        let k_tg = router.resolve_session_key_with_agent(&make("telegram"), "main");
        let k_sl = router.resolve_session_key_with_agent(&make("slack"), "main");
        assert_eq!(k_tg.to_key_string(), "agent:main:main");
        assert_eq!(k_sl.to_key_string(), "agent:main:main");
        assert_eq!(k_tg.to_key_string(), k_sl.to_key_string());
    }

    #[tokio::test]
    async fn independent_chat_preserves_main_dm_and_next_epoch_on_sqlite() {
        use crate::gateway::session_manager::{SessionManager, SessionManagerConfig};
        let root = tempfile::tempdir().unwrap();
        let store = SessionManager::new(SessionManagerConfig {
            db_path: root.path().join("sessions.db"),
            ..Default::default()
        })
        .unwrap();
        check_independent_chat_main_dm(Arc::new(store)).await;
    }

    #[tokio::test]
    async fn independent_chat_preserves_main_dm_and_next_epoch_on_files() {
        use crate::gateway::session_store::file_backend::{
            FileSessionStore, FileSessionStoreConfig,
        };
        let root = tempfile::tempdir().unwrap();
        let store = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: root.path().to_owned(),
            ..Default::default()
        })
        .unwrap();
        check_independent_chat_main_dm(Arc::new(store)).await;
    }

    async fn check_independent_chat_main_dm(
        store: Arc<dyn crate::gateway::session_store::SessionStore>,
    ) {
        use crate::gateway::{
            caller_identity::with_verified_caller_identity,
            event_bus::GatewayEventBus,
            execution_engine::SimpleExecutionEngine,
            handlers::{agent::AgentRunManager, chat::ChatSendParams},
            router::{AgentRouter, SessionKey},
        };
        use aleph_protocol::chat_handoff::SwitchAgent;
        use serde_json::json;

        let _home = crate::utils::paths::IsolatedAlephHome::new();
        crate::session::in_process::install_test_session_service();
        let (_scratch, agents) = runtime_registry_with(&["main", "second"]).await;
        let mut router = AgentRouter::new();
        router.set_session_store(store.clone());
        let bus = Arc::new(GatewayEventBus::new());
        let runs = Arc::new(
            AgentRunManager::new(
                Arc::new(router),
                bus.clone(),
                agents.clone(),
                Arc::new(SimpleExecutionEngine::new(Default::default())),
            )
            .with_session_store(store.clone()),
        );
        let mut inbound = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default().with_dm_scope(DmScope::Main),
        )
        .with_session_store(store.clone());
        inbound.agent_registry = Some(agents);
        inbound.register_channel_config(
            "telegram",
            ChannelConfig {
                dm_policy: DmPolicy::Allowlist,
                allow_from: vec!["owner".into()],
                ..Default::default()
            },
        );
        let ordinary: ChatSendParams = serde_json::from_value(json!({"message":"hello"})).unwrap();
        let original = runs.route_chat(&ordinary).await.unwrap().session_key;
        assert_eq!(original, SessionKey::main("main").with_epoch(1));
        store.get_or_create(&original).await.unwrap();

        let check_dm = async |id: &str| {
            let mut dm = dm_on("telegram");
            dm.id = MessageId::new(id);
            let (agent, _) = inbound.resolve_agent_id_async(&dm).await.unwrap();
            let (route, _, _) = inbound.capture_bound_route(&dm).await.unwrap();
            let BoundRoute::Authorized(context) = route else {
                panic!("allowlisted sender was redirected to pairing");
            };
            assert_eq!(agent, "main");
            assert_eq!(context.session_key, original);
        };
        check_dm("before").await;
        with_verified_caller_identity(
            Some("member".into()),
            Some("alice".into()),
            true,
            None,
            Some("alice".into()),
            async {
                let independent = serde_json::from_value(json!({
                    "message":"private", "independent_chat":true, "agent_id":"main"
                }))
                .unwrap();
                let route = runs.route_chat(&independent).await.unwrap();
                let key = route.session_key;
                assert_ne!(key, original);
                let mut admission = route.admission.unwrap();
                assert_eq!(admission.binding().agent_id, "main");
                let request = crate::gateway::handlers::agent::build_run_request(
                    "first-dm-isolation".into(),
                    &key,
                    independent.agent,
                    None,
                    Some(&store),
                    admission.agent().config(),
                )
                .await
                .unwrap();
                admission.publish_first_send(&request, &bus).await.unwrap();
                drop(admission);
                let binding = runs
                    .handoff()
                    .unwrap()
                    .switch_agent(SwitchAgent {
                        session_key: key.to_key_string(),
                        agent_id: "second".into(),
                        expected_revision: 0,
                        request_id: "switch".into(),
                    })
                    .await
                    .unwrap();
                assert_eq!(binding.agent_id, "second");
            },
        )
        .await;
        check_dm("after").await;
        let next = runs.route_chat(&ordinary).await.unwrap();
        assert_eq!(next.session_key, SessionKey::main("main").with_epoch(2));
    }

    #[tokio::test]
    async fn lossy_windows_recovery_does_not_route_to_zero_on_scan_errors() {
        use crate::gateway::session_store::{
            file_backend::{FileSessionStore, FileSessionStoreConfig, WINDOWS_SESSION_DIRS},
            SessionStore,
        };
        use crate::routing::session_key::SessionKey;

        WINDOWS_SESSION_DIRS
            .scope((), async {
                let tmp = tempfile::tempdir().unwrap();
                let store = Arc::new(
                    FileSessionStore::new(FileSessionStoreConfig {
                        base_dir: tmp.path().to_owned(),
                        ..Default::default()
                    })
                    .unwrap(),
                );
                let base = SessionKey::main("main");
                let current = base.with_epoch(2);
                store.get_or_create(&base).await.unwrap();
                store.get_or_create(&current).await.unwrap();
                store.close_session(&base, None).await.unwrap();
                let router = InboundMessageRouter::new(
                    Arc::new(ChannelRegistry::new()),
                    Arc::new(SqlitePairingStore::in_memory().unwrap()),
                    RoutingConfig::default().with_dm_scope(DmScope::Main),
                )
                .with_session_store(store.clone());
                let mut message = cb_message();
                message.id = MessageId::new("dm-epoch");
                message.text = "hello".into();
                let recovered = tmp.path().join(".recovered");
                std::fs::write(&recovered, b"not a directory").unwrap();
                let (route, _, _) = router.capture_bound_route(&message).await.unwrap();
                let (BoundRoute::Pairing(context) | BoundRoute::Authorized(context)) = route;
                assert_eq!(context.session_key, current);
                assert_eq!(
                    store
                        .get_current_epoch(&base.base_key_pattern())
                        .await
                        .unwrap(),
                    2
                );
                #[cfg(unix)]
                {
                    std::fs::remove_file(&recovered).unwrap();
                    std::os::unix::fs::symlink(&recovered, &recovered).unwrap();
                    assert!(store
                        .reserve_next_epoch(&base.base_key_pattern())
                        .await
                        .is_err());
                    let mut group = message.clone();
                    group.is_group = true;
                    group.conversation_id = ConversationId::new("group-123");
                    let context = router
                        .build_context_with_agent(&group, "main", None)
                        .await
                        .unwrap();
                    assert_eq!(
                        context.session_key,
                        SessionKey::group(
                            "main",
                            "telegram",
                            crate::routing::session_key::PeerKind::Group,
                            "group-123"
                        )
                    );
                    assert!(matches!(
                        router.capture_bound_route(&message).await,
                        Err(BoundRouteError::ContextUnavailable)
                    ));
                    assert!(matches!(
                        router.handle_message(message).await,
                        Err(RoutingError::Execution(_))
                    ));
                }
            })
            .await;
    }

    #[tokio::test]
    async fn lossy_windows_recovery_routes_the_next_dm_past_the_closed_epoch() {
        use crate::gateway::session_store::{
            file_backend::{FileSessionStore, FileSessionStoreConfig, WINDOWS_SESSION_DIRS},
            migration::repair_session_metadata,
            types::MessageRecord,
            SessionStore,
        };
        use crate::routing::session_key::SessionKey;

        WINDOWS_SESSION_DIRS
            .scope((), async {
                let tmp = tempfile::tempdir().unwrap();
                let config = FileSessionStoreConfig {
                    base_dir: tmp.path().to_owned(),
                    ..Default::default()
                };
                let base = SessionKey::main("main");
                let current = base.with_epoch(1);
                let store = FileSessionStore::new(config.clone()).unwrap();
                store.get_or_create(&base).await.unwrap();
                store.get_or_create(&current).await.unwrap();
                store.close_session(&base, None).await.unwrap();
                drop(store);
                let dir = tmp.path().join("agent_main_main_s1");
                std::fs::write(dir.join("metadata.json"), "{torn").unwrap();
                assert_eq!(repair_session_metadata(tmp.path()).await.quarantined, 1);
                assert!(!dir.exists());
                assert_eq!(repair_session_metadata(tmp.path()).await.quarantined, 0);

                let store = Arc::new(FileSessionStore::new(config.clone()).unwrap());
                let router = InboundMessageRouter::new(
                    Arc::new(ChannelRegistry::new()),
                    Arc::new(SqlitePairingStore::in_memory().unwrap()),
                    RoutingConfig::default().with_dm_scope(DmScope::Main),
                )
                .with_session_store(store.clone());
                let mut message = cb_message();
                message.text = "hello".into();
                let context = router
                    .build_context_with_agent(&message, "main", None)
                    .await
                    .unwrap();
                assert_eq!(context.session_key, current);
                assert_eq!(
                    store
                        .get_current_epoch(&base.base_key_pattern())
                        .await
                        .unwrap(),
                    1
                );
                assert!(store.get_metadata(&current).await.unwrap().is_none());
                store.get_or_create(&context.session_key).await.unwrap();
                assert!(store.get_history(&current, None).await.unwrap().is_empty());
                store
                    .append_message(
                        &context.session_key,
                        MessageRecord {
                            id: "post-recovery".into(),
                            role: "user".into(),
                            content: message.text,
                            timestamp: message.timestamp.timestamp(),
                            metadata: None,
                            input_tokens: 0,
                            output_tokens: 0,
                            tool_call_id: None,
                            tool_name: None,
                        },
                    )
                    .await
                    .unwrap();
                drop(router);
                drop(store);
                let store = FileSessionStore::new(config).unwrap();
                assert!(store.get_history(&base, None).await.unwrap().is_empty());
                let rows = store.get_history(&current, None).await.unwrap();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].content, "hello");
                assert_eq!(
                    store
                        .reserve_next_epoch(&base.base_key_pattern())
                        .await
                        .unwrap(),
                    2
                );
            })
            .await;
    }

    /// Reverse guard: default PerPeer keeps DM isolated by peer (zero regression).
    #[test]
    fn dm_per_peer_scope_stays_isolated() {
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(), // PerPeer
        );
        let msg = InboundMessage {
            id: MessageId::new("m2"),
            channel_id: ChannelId::new("telegram"),
            conversation_id: ConversationId::new("dm-conv"),
            sender_id: UserId::new("owner"),
            sender_name: None,
            text: "hi".to_string(),
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            reply_to: None,
            is_group: false,
            raw: None,
            metadata: vec![],
        };
        let key = router.resolve_session_key_with_agent(&msg, "main");
        // Fallback uses SessionKey::dm (matching the bound-route path) →
        // PerPeer drops the channel → "agent:main:peer:owner" — the same key
        // the configured-binding path and the harness produce, so history is
        // not split.
        assert_eq!(key.to_key_string(), "agent:main:peer:owner");
    }

    /// PerChannelPeer DM fallback also agrees with the bound-route path's
    /// key shape (`agent:{a}:{channel}:dm:{peer}`) — not the legacy
    /// `peer:{channel}-dm-{peer}` mangling.
    #[test]
    fn dm_per_channel_peer_scope_fallback_agrees_with_bound_route_path() {
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default().with_dm_scope(DmScope::PerChannelPeer),
        );
        let msg = InboundMessage {
            id: MessageId::new("m2b"),
            channel_id: ChannelId::new("telegram"),
            conversation_id: ConversationId::new("dm-conv"),
            sender_id: UserId::new("owner"),
            sender_name: None,
            text: "hi".to_string(),
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            reply_to: None,
            is_group: false,
            raw: None,
            metadata: vec![],
        };
        let key = router.resolve_session_key_with_agent(&msg, "main");
        assert_eq!(key.to_key_string(), "agent:main:telegram:dm:owner");
    }

    /// Different agents get separate Main sessions, no cross-contamination.
    #[test]
    fn dm_main_scope_different_agents_isolated() {
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default().with_dm_scope(DmScope::Main),
        );
        let msg = InboundMessage {
            id: MessageId::new("m3"),
            channel_id: ChannelId::new("telegram"),
            conversation_id: ConversationId::new("dm-conv"),
            sender_id: UserId::new("owner"),
            sender_name: None,
            text: "hi".to_string(),
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            reply_to: None,
            is_group: false,
            raw: None,
            metadata: vec![],
        };
        let work = router.resolve_session_key_with_agent(&msg, "work");
        let personal = router.resolve_session_key_with_agent(&msg, "personal");
        assert_eq!(work.to_key_string(), "agent:work:main");
        assert_eq!(personal.to_key_string(), "agent:personal:main");
        assert_ne!(work.to_key_string(), personal.to_key_string());
    }

    fn env_store_with_binding(
        bindings: &[(&str, &str)],
    ) -> (tempfile::TempDir, Arc<AgentEnvStore>) {
        use crate::gateway::agent_env::AgentEnvStoreConfig;
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            AgentEnvStore::new(AgentEnvStoreConfig {
                db_path: temp.path().join("env.db"),
                default_profile: "default".to_string(),
            })
            .unwrap(),
        );
        for (channel, agent) in bindings {
            store.set_active_agent(channel, agent).unwrap();
        }
        (temp, store)
    }

    fn dm_on(channel: &str) -> InboundMessage {
        InboundMessage {
            id: MessageId::new("m-resolve"),
            channel_id: ChannelId::new(channel),
            conversation_id: ConversationId::new("conv-x"),
            sender_id: UserId::new("owner"),
            sender_name: None,
            text: "hi".to_string(),
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            reply_to: None,
            is_group: false,
            raw: None,
            metadata: vec![],
        }
    }

    /// An explicit per-channel `agent_switch` binding must win over the configured
    /// *default* agent when route_bindings exist but none govern this channel —
    /// otherwise the switch tool is a silent no-op the moment any routing is set.
    #[tokio::test]
    async fn explicit_binding_overrides_default_route() {
        use crate::routing::config::MatchRule;
        // Route binding only governs `discord`; a `telegram` DM falls to Default.
        let binding = RouteBinding {
            agent_id: "work".to_string(),
            match_rule: MatchRule {
                channel: Some("discord".to_string()),
                ..Default::default()
            },
        };
        let (_env_scratch, env_store) = env_store_with_binding(&[("telegram", "trader")]);
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_route_bindings(vec![binding], SessionConfig::default(), "main")
        .with_workspace_manager(env_store);

        let (agent, route) = router
            .resolve_agent_id_async(&dm_on("telegram"))
            .await
            .unwrap();
        assert_eq!(
            agent, "trader",
            "explicit switch must beat the default route"
        );
        assert!(
            route.is_none(),
            "override must rebuild the session key (route=None)"
        );
    }

    /// Inverse guard: a *specific* matching route binding is NOT overridden by a
    /// channel-level workspace binding — carefully-scoped routing config wins.
    #[tokio::test]
    async fn specific_route_binding_is_not_overridden() {
        use crate::routing::config::MatchRule;
        let binding = RouteBinding {
            agent_id: "work".to_string(),
            match_rule: MatchRule {
                channel: Some("discord".to_string()),
                ..Default::default()
            },
        };
        let (_env_scratch, env_store) = env_store_with_binding(&[("discord", "trader")]);
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_route_bindings(vec![binding], SessionConfig::default(), "main")
        .with_workspace_manager(env_store);

        let (agent, _route) = router
            .resolve_agent_id_async(&dm_on("discord"))
            .await
            .unwrap();
        assert_eq!(
            agent, "work",
            "specific channel route binding must win over workspace override"
        );
    }

    /// Ghost gate: a *specific* route binding naming an agent absent from the
    /// runtime registry must fall through to Tier 2 / Tier 3 instead of
    /// bricking the channel with per-message `AgentNotFound`.
    #[tokio::test]
    async fn ghost_specific_route_binding_falls_back() {
        use crate::routing::config::MatchRule;
        let binding = RouteBinding {
            agent_id: "ghost".to_string(),
            match_rule: MatchRule {
                channel: Some("discord".to_string()),
                ..Default::default()
            },
        };
        let mut router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_route_bindings(vec![binding], SessionConfig::default(), "main");
        // Empty registry → every bound agent is a ghost.
        router.agent_registry = Some(Arc::new(
            crate::gateway::agent_instance::AgentRegistry::new(),
        ));

        let (agent, route) = router
            .resolve_agent_id_async(&dm_on("discord"))
            .await
            .unwrap();
        assert_eq!(
            agent, "main",
            "ghost route binding must fall back to the default agent"
        );
        assert!(route.is_none(), "fallback must rebuild the session key");
    }

    /// Polarity pin for the ghost gate: with the bound agent PRESENT in the
    /// registry, the specific route binding is honoured unchanged.
    #[tokio::test]
    async fn live_specific_route_binding_is_honoured() {
        use crate::gateway::agent_instance::{AgentInstance, AgentInstanceConfig, AgentRegistry};
        use crate::routing::config::MatchRule;
        let binding = RouteBinding {
            agent_id: "work".to_string(),
            match_rule: MatchRule {
                channel: Some("discord".to_string()),
                ..Default::default()
            },
        };
        let temp = tempfile::tempdir().unwrap();
        let sm = Arc::new(
            crate::gateway::session_manager::SessionManager::new(
                crate::gateway::session_manager::SessionManagerConfig {
                    db_path: temp.path().join("sessions.db"),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let registry = Arc::new(AgentRegistry::new());
        registry
            .register(
                AgentInstance::new(
                    AgentInstanceConfig {
                        agent_id: "work".to_string(),
                        workspace: temp.path().join("ws"),
                        agent_dir: temp.path().join("agents"),
                        ..Default::default()
                    },
                    sm,
                )
                .unwrap(),
            )
            .await;
        let mut router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_route_bindings(vec![binding], SessionConfig::default(), "main");
        router.agent_registry = Some(registry);

        let (agent, route) = router
            .resolve_agent_id_async(&dm_on("discord"))
            .await
            .unwrap();
        assert_eq!(agent, "work", "live route binding must be honoured");
        assert!(route.is_some(), "specific match carries its resolved route");
    }

    // ── stale-binding self-heal (fail-soft on the hot path) ───────────────

    async fn runtime_registry_with(
        ids: &[&str],
    ) -> (Vec<tempfile::TempDir>, Arc<crate::gateway::AgentRegistry>) {
        use crate::gateway::agent_instance::AgentInstanceConfig;
        use crate::gateway::session_manager::{SessionManager, SessionManagerConfig};
        let registry = Arc::new(crate::gateway::AgentRegistry::new());
        // Guards must outlive the registry they back.
        let mut scratch = Vec::new();
        for id in ids {
            let root_guard = tempfile::tempdir().unwrap();
            let root = root_guard.path().to_path_buf();
            scratch.push(root_guard);
            let sm: Arc<dyn crate::gateway::session_store::SessionStore> = Arc::new(
                SessionManager::new(SessionManagerConfig {
                    db_path: root.join("sessions.db"),
                    ..Default::default()
                })
                .unwrap(),
            );
            registry
                .register_config(
                    AgentInstanceConfig {
                        agent_id: (*id).to_string(),
                        workspace: root.join("workspace"),
                        agent_dir: root.join("state"),
                        ..Default::default()
                    },
                    sm,
                )
                .await;
        }
        (scratch, registry)
    }

    /// A binding pointing at an agent missing from the runtime registry (its
    /// TOML definition removed before a restart, or a crash between delete
    /// steps) must fall back to default routing instead of bricking the
    /// channel — a ghost resolution fails every message with AgentNotFound
    /// and the user loses the very LLM they'd need to run `agent_switch`.
    #[tokio::test]
    async fn stale_binding_falls_back_to_default() {
        let (_env_scratch, env_store) = env_store_with_binding(&[("telegram", "deleted-agent")]);
        let mut router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_workspace_manager(env_store);
        let (_reg_scratch, reg) = runtime_registry_with(&["main"]).await;
        router.agent_registry = Some(reg);

        let (agent, _route) = router
            .resolve_agent_id_async(&dm_on("telegram"))
            .await
            .unwrap();
        assert_eq!(
            agent, "main",
            "ghost binding must fail soft to the default agent"
        );
        // The binding row is kept: re-registering the agent revives the
        // user's explicit switch instead of silently destroying it.
        assert_eq!(
            router
                .workspace_manager
                .as_ref()
                .unwrap()
                .get_active_agent("telegram")
                .unwrap()
                .as_deref(),
            Some("deleted-agent")
        );
    }

    /// The registry validation must not break healthy bindings.
    #[tokio::test]
    async fn valid_binding_passes_registry_validation() {
        let (_env_scratch, env_store) = env_store_with_binding(&[("telegram", "trader")]);
        let mut router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_workspace_manager(env_store);
        let (_reg_scratch, reg) = runtime_registry_with(&["main", "trader"]).await;
        router.agent_registry = Some(reg);

        let (agent, _route) = router
            .resolve_agent_id_async(&dm_on("telegram"))
            .await
            .unwrap();
        assert_eq!(agent, "trader");
    }

    fn bot_authored_msg(id: &str) -> InboundMessage {
        use crate::gateway::channel::MessageMeta;
        InboundMessage {
            id: MessageId::new(id),
            channel_id: ChannelId::new("telegram"),
            conversation_id: ConversationId::new("conv-bot"),
            sender_id: UserId::new("other-bot"),
            sender_name: None,
            text: "ping".to_string(),
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            reply_to: None,
            is_group: false,
            raw: None,
            metadata: vec![MessageMeta::BotAuthored],
        }
    }

    /// pair_loop_check: human-authored messages bypass the guard entirely
    /// (no metadata → guard skipped, returns true).
    #[test]
    fn pair_loop_check_skips_human_messages() {
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        );
        let human = InboundMessage {
            id: MessageId::new("m-h"),
            channel_id: ChannelId::new("telegram"),
            conversation_id: ConversationId::new("conv-h"),
            sender_id: UserId::new("human"),
            sender_name: None,
            text: "hi".to_string(),
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            reply_to: None,
            is_group: false,
            raw: None,
            metadata: vec![],
        };
        for _ in 0..1_000 {
            assert!(router.pair_loop_check(&human));
        }
    }

    /// pair_loop_check: a public SMS sender exceeding the bounded typed
    /// binding/peer/provider/service budget is suppressed. The metadata does
    /// not prove whether the peer is a human or an auto-responder, so this is
    /// deliberately fail-closed after the configured burst limit.
    #[test]
    fn pair_loop_check_suppresses_repeated_public_sms_lineage() {
        let cfg = PairLoopGuardConfig {
            enabled: true,
            max_events_per_window: 3,
            window_seconds: 60,
            cooldown_seconds: 30,
        };
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_bot_loop_protection(cfg);

        // First 3 distinct provider messages from the same typed SMS lineage fit.
        for i in 0..3 {
            assert!(router.pair_loop_check(&public_sms_message(&format!("sms-{i}"))));
        }
        // 4th tips that binding/peer/provider/service key into cooldown.
        assert!(!router.pair_loop_check(&public_sms_message("sms-3")));
        // Subsequent attempts during cooldown remain blocked before owner state.
        assert!(!router.pair_loop_check(&public_sms_message("sms-4")));
    }

    /// pair_loop_check: separate public SMS peers retain separate budgets, so
    /// ordinary turns from another caller are not suppressed by the loop guard.
    #[test]
    fn pair_loop_check_keeps_distinct_public_sms_peers_separate() {
        let cfg = PairLoopGuardConfig {
            enabled: true,
            max_events_per_window: 3,
            window_seconds: 60,
            cooldown_seconds: 30,
        };
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_bot_loop_protection(cfg);

        for i in 0..4 {
            let msg = public_sms_message_from_peer(&format!("loop-{i}"), "+15552223333");
            let allowed = router.pair_loop_check(&msg);
            assert_eq!(allowed, i < 3, "first peer should hit the SMS loop cap");
        }

        assert!(
            router.pair_loop_check(&public_sms_message_from_peer("normal-1", "+15554445555")),
            "a distinct inbound caller turn must not inherit another peer's cooldown"
        );
    }

    /// Only typed public SMS Stop aliases bypass the budget; ordinary caller
    /// text, approval replies and other slash commands stay suppressed.
    #[test]
    fn pair_loop_check_sms_stop_aliases_bypass_without_spending_or_resetting_budget() {
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_bot_loop_protection(PairLoopGuardConfig {
            enabled: true,
            max_events_per_window: 1,
            window_seconds: 60,
            cooldown_seconds: 30,
        });
        let aliases = ["/stop", "/abort", " /StOp@relay now ", "/ABORT@relay"];
        for text in aliases {
            let mut msg = public_sms_message(text);
            msg.text = text.into();
            assert!(router.pair_loop_check(&msg), "{text}");
        }
        assert!(router.pair_loop_check(&public_sms_message("first-turn")));
        assert!(!router.pair_loop_check(&public_sms_message("trip-cooldown")));
        for text in aliases {
            let mut msg = public_sms_message(text);
            msg.text = text.into();
            assert!(router.pair_loop_check(&msg), "{text}");
        }
        for text in [
            "hello",
            "stop",
            "please /stop",
            "/stop-not-really",
            "/abort-not-really",
            "/approve 1 once",
            "/deny 1",
            "/help",
            "/btw hello",
        ] {
            let mut msg = public_sms_message(text);
            msg.text = text.into();
            assert!(!router.pair_loop_check(&msg), "{text} must stay suppressed");
        }
    }

    /// Ordinary BotAuthored traffic retains its original loop protection,
    /// even when its text is a canonical Stop alias.
    #[test]
    fn pair_loop_check_ordinary_bot_stop_aliases_stay_suppressed() {
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_bot_loop_protection(PairLoopGuardConfig {
            enabled: true,
            max_events_per_window: 1,
            window_seconds: 60,
            cooldown_seconds: 30,
        });
        assert!(router.pair_loop_check(&bot_authored_msg("first-bot")));
        assert!(!router.pair_loop_check(&bot_authored_msg("trip-bot-cooldown")));
        for text in ["/stop", "/abort", "/STOP@relay"] {
            let mut msg = bot_authored_msg(text);
            msg.text = text.into();
            assert!(
                !router.pair_loop_check(&msg),
                "{text} is not typed public SMS"
            );
        }
    }

    /// Captures the actual outbound message instead of counting calls to `send`.
    struct RecordingReplyChannel {
        info: crate::gateway::channel::ChannelInfo,
        state: crate::gateway::channel::ChannelState,
        replies: tokio::sync::mpsc::UnboundedSender<OutboundMessage>,
    }

    #[async_trait::async_trait]
    impl crate::gateway::channel::Channel for RecordingReplyChannel {
        fn info(&self) -> &crate::gateway::channel::ChannelInfo {
            &self.info
        }
        fn state(&self) -> &crate::gateway::channel::ChannelState {
            &self.state
        }
        async fn start(&mut self) -> crate::gateway::channel::ChannelResult<()> {
            Ok(())
        }
        async fn stop(&mut self) -> crate::gateway::channel::ChannelResult<()> {
            Ok(())
        }
        fn send(&self, message: OutboundMessage) -> crate::gateway::channel::SendOperation {
            let replies = self.replies.clone();
            Box::pin(async move {
                replies.send(message).expect("reply collector is live");
                Ok(crate::gateway::channel::SendResult {
                    message_id: MessageId::new("cooldown-reply"),
                    timestamp: chrono::Utc::now(),
                })
            })
        }
    }

    async fn assert_sms_cooldown_run_loop_cancellation(coalescing: bool) {
        use crate::gateway::channel::{
            ChannelCapabilities, ChannelInfo, ChannelState, ChannelStatus,
        };
        use crate::gateway::telecom::public_admission::{PublicAdmission, PublicRunRegistry};

        let binding = if coalescing {
            "sms-cooldown-cancel-coalesced"
        } else {
            "sms-cooldown-cancel-direct"
        };
        let sms = |id: &str, text: &str| {
            let mut msg = public_sms_message(id);
            msg.text = text.into();
            let crate::gateway::channel::MessageMeta::Sms(meta) = &mut msg.metadata[0] else {
                panic!("SMS fixture must carry typed metadata");
            };
            meta.binding_ref = binding.into();
            msg
        };
        let channels = Arc::new(ChannelRegistry::new());
        let (replies, mut reply_rx) = tokio::sync::mpsc::unbounded_channel();
        channels
            .register(Box::new(RecordingReplyChannel {
                info: ChannelInfo {
                    id: ChannelId::new("sms"),
                    name: "SMS cooldown probe".into(),
                    channel_type: "test".into(),
                    status: ChannelStatus::Connected,
                    capabilities: ChannelCapabilities::default(),
                },
                state: ChannelState::new(8),
                replies,
            }))
            .await;
        let mut router = InboundMessageRouter::new(
            channels,
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_bot_loop_protection(PairLoopGuardConfig {
            enabled: true,
            max_events_per_window: 1,
            window_seconds: 60,
            cooldown_seconds: 30,
        });
        if coalescing {
            router = router.with_coalescer(super::super::coalescer::CoalescingConfig {
                debounce_ms: 0,
                ..Default::default()
            });
        }
        let router = Arc::new(router);
        let ctx = executor::telecom_public_from_message_meta(&sms("ctx", "hello").metadata)
            .expect("typed SMS public context");
        let registry = PublicRunRegistry::global();
        let PublicAdmission::Admitted(permit) = registry.try_admit(&ctx) else {
            panic!("isolated test binding must admit a live public run");
        };
        let cancel = permit.cancel_token();
        // Prove the public executor and reply collector are live: without
        // the receive-path guard, ordinary text on this busy binding replies.
        router
            .handle_message(sms("collector-probe", "hello"))
            .await
            .unwrap();
        let probe = tokio::time::timeout(Duration::from_secs(1), reply_rx.recv())
            .await
            .expect("public busy reply must reach the collector")
            .expect("reply collector stays open");
        assert_eq!(
            probe.text,
            crate::gateway::telecom::public_admission::public_busy_notice()
        );
        assert!(!cancel.is_cancelled());
        assert!(router.pair_loop_check(&sms("prime", "hello")));
        assert!(!router.pair_loop_check(&sms("trip", "hello")));

        // Exercise each real receive branch with negative inputs and a replay
        // whose text changes to Stop. Dedup must drop it before the bypass.
        let (tx, rx) = broadcast::channel(32);
        for (i, text) in [
            "hello",
            "stop",
            "please /stop",
            "/stop-not-really",
            "/abort-not-really",
            "/approve 1 once",
            "/deny 1",
            "/help",
            "/btw hello",
        ]
        .iter()
        .enumerate()
        {
            tx.send(sms(&format!("negative-{i}"), text)).unwrap();
        }
        tx.send(sms("negative-0", "/stop")).unwrap();
        drop(tx);
        router.clone().run_loop(rx, CancellationToken::new()).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(50), reply_rx.recv())
                .await
                .is_err(),
            "suppressed SMS must not reach the public executor or emit a busy reply"
        );
        assert!(
            !cancel.is_cancelled(),
            "negative/replayed SMS must not cancel"
        );
        drop(permit);

        // Hold a real global-registry permit and observe its cancellation
        // token, not a mock callback or merely pair_loop_check's return value.
        for (i, text) in [" /StOp@relay now ", "/ABORT"].iter().enumerate() {
            let PublicAdmission::Admitted(permit) = registry.try_admit(&ctx) else {
                panic!("previous public permit must release on drop");
            };
            let cancel = permit.cancel_token();
            let (tx, rx) = broadcast::channel(8);
            tx.send(sms(&format!("cancel-{i}"), text)).unwrap();
            drop(tx);
            router.clone().run_loop(rx, CancellationToken::new()).await;
            tokio::time::timeout(Duration::from_secs(1), cancel.cancelled())
                .await
                .expect("Stop alias must cancel the real public run during cooldown");
            assert!(cancel.is_cancelled());
            assert!(reply_rx.try_recv().is_err(), "Stop must not emit a reply");
            assert!(
                !router.pair_loop_check(&sms(&format!("still-cooling-{i}"), "hello")),
                "cancellation must not clear the SMS cooldown"
            );
            drop(permit);
        }
    }

    #[tokio::test]
    #[serial_test::serial(spend_global_policy)]
    async fn run_loop_direct_sms_cooldown_preserves_negatives_dedup_and_cancels_public_run() {
        assert_sms_cooldown_run_loop_cancellation(false).await;
    }

    #[tokio::test]
    #[serial_test::serial(spend_global_policy)]
    async fn run_loop_coalesced_sms_cooldown_preserves_negatives_dedup_and_cancels_public_run() {
        assert_sms_cooldown_run_loop_cancellation(true).await;
    }

    /// pair_loop_check: a bot-authored sender exceeding the configured budget
    /// is suppressed; subsequent attempts during cooldown stay suppressed.
    #[test]
    fn pair_loop_check_suppresses_bot_storm() {
        let cfg = PairLoopGuardConfig {
            enabled: true,
            max_events_per_window: 3,
            window_seconds: 60,
            cooldown_seconds: 30,
        };
        let router = InboundMessageRouter::new(
            Arc::new(ChannelRegistry::new()),
            Arc::new(SqlitePairingStore::in_memory().unwrap()),
            RoutingConfig::default(),
        )
        .with_bot_loop_protection(cfg);

        // First 3 events fit in the budget.
        for i in 0..3 {
            assert!(router.pair_loop_check(&bot_authored_msg(&format!("m{i}"))));
        }
        // 4th tips the pair into cooldown.
        assert!(!router.pair_loop_check(&bot_authored_msg("m3")));
        // Subsequent attempts during cooldown remain blocked.
        assert!(!router.pair_loop_check(&bot_authored_msg("m4")));
    }
}
