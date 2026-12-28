//! Live owners for authenticated Shell effects. No route is reconstructed from tool arguments.

#[cfg(any(test, feature = "test-helpers"))]
pub(crate) mod guided_fixture;

use super::{
    is_unattended, slash_skill_scope, RunRequest, CHANNEL_TOOL_PERMISSIONS_KEY,
    RESUME_TIER_CEILING_KEY,
};
use crate::approval::CallIdentity;
use crate::config::types::policies::exec_tier::ShellEffect;
use crate::config::types::{
    agents_def::agent_admits_user,
    policies::{PanelIngress, ToolPermissionsConfig, EXEC_TIER_SESSION_KEY},
};
use crate::extension::PermissionAction;
use crate::gateway::agent_instance::{AgentInstance, AgentRegistry};
use crate::gateway::busy_queue::paired_shell_owners_for_run;
use crate::gateway::desktop_capability::{NativeHandoffRequest, NativeOrigin};
use crate::gateway::router::SessionKey;
use crate::gateway::security::store::{Binding, ShellAccountGuard};
use crate::gateway::server::connection::dispatch::PanelShellOrigin;
use crate::gateway::session_store::file_backend::{ShellSessionGuard, ShellSessionIdentity};
use crate::gateway::session_store::SessionStore;
use crate::sandbox::shell_lifecycle::ShellEffectDenied;
use crate::sandbox::Sandbox;
use crate::sync_primitives::Arc;
use aleph_desktop::shell_auth::NativeTarget;
use tokio::sync::RwLock;

/// Created only inside the live session, account, policy and binding guards.
pub(crate) struct VerifiedOrigin {
    requester: String,
    session: String,
    ingress: PanelIngress,
    device: [u8; 32],
    operator: String,
}

impl VerifiedOrigin {
    pub(crate) fn matches(
        &self,
        requester: &str,
        session: &str,
        ingress: PanelIngress,
        device: &[u8; 32],
        operator: &str,
    ) -> bool {
        self.requester == requester
            && self.session == session
            && self.ingress == ingress
            && &self.device == device
            && self.operator == operator
    }

    #[cfg(test)]
    pub(crate) fn same_actor_fixture(ingress: PanelIngress) -> Self {
        Self {
            operator: "alice".into(),
            ..Self::fixture(ingress)
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture(ingress: PanelIngress) -> Self {
        Self {
            requester: "alice".into(),
            session: "session".into(),
            ingress,
            device: [1; 32],
            operator: "operator".into(),
        }
    }
}

/// Consumed once while constructing the live native handoff.
pub(crate) struct LiveGrant {
    action_id: uuid::Uuid,
    target: NativeTarget,
    origin: VerifiedOrigin,
    call: CallIdentity,
}

impl LiveGrant {
    pub(crate) fn for_verified_origin(
        action_id: uuid::Uuid,
        target: NativeTarget,
        origin: &VerifiedOrigin,
        call: CallIdentity,
    ) -> Self {
        Self {
            action_id,
            target,
            origin: VerifiedOrigin {
                requester: origin.requester.clone(),
                session: origin.session.clone(),
                ingress: origin.ingress,
                device: origin.device,
                operator: origin.operator.clone(),
            },
            call,
        }
    }

    pub(crate) fn new(target: NativeTarget, origin: VerifiedOrigin, call: CallIdentity) -> Self {
        Self {
            action_id: uuid::Uuid::new_v4(),
            target,
            origin,
            call,
        }
    }

    pub(crate) fn consume(self, current: &CallIdentity) -> Option<NativeHandoffRequest> {
        if self.call != *current || current.call_id.is_empty() {
            return None;
        }
        Some(NativeHandoffRequest {
            action_id: self.action_id.to_string(),
            session_key: self.origin.session,
            paired_requester: self.origin.requester,
            origin: NativeOrigin::from(self.origin.ingress),
            binding: self.target.binding,
            operation: self.target.operation,
        })
    }
}

pub(super) struct ChannelShellSnapshot {
    pub(super) policy: ChannelShellPolicy,
    pub(super) session: crate::gateway::session_store::file_backend::ChannelShellSession,
}

pub(super) struct ChannelShellPolicy {
    config: Arc<RwLock<crate::Config>>,
    tier: crate::config::types::policies::ExecTier,
    permissions: ToolPermissionsConfig,
    panel: Option<(PanelIngress, Option<ToolPermissionsConfig>, u64)>,
}

impl ChannelShellPolicy {
    pub(super) fn new(
        config: &Arc<RwLock<crate::Config>>,
        tier: crate::config::types::policies::ExecTier,
        permissions: crate::config::types::policies::ToolPermissionsConfig,
    ) -> Self {
        Self {
            config: config.clone(),
            tier,
            permissions,
            panel: None,
        }
    }

    pub(super) fn for_panel(
        mut self,
        key: PanelIngress,
        policy: Option<ToolPermissionsConfig>,
        epoch: u64,
    ) -> Self {
        self.panel = Some((key, policy, epoch));
        self
    }

    fn with_current<T>(&self, apply: impl FnOnce() -> Option<T>) -> Option<T> {
        let _policy = self.pin().ok()?;
        apply()
    }

    fn pin(&self) -> Result<tokio::sync::RwLockReadGuard<'_, crate::Config>, PanelRefusal> {
        let config = self
            .config
            .try_read()
            .map_err(|_| PanelRefusal::PolicyBusy)?;
        if config.policies.exec_tier != self.tier
            || config.policies.tool_permissions != self.permissions
            || self.panel.as_ref().is_some_and(|(key, expected, epoch)| {
                config.policies.shell_epoch(*key) != *epoch
                    || config.policies.panel_ingress.get(*key) != expected.as_ref()
            })
        {
            return Err(PanelRefusal::Changed("policy"));
        }
        Ok(config)
    }
}

/// Recheck ordinary Panel calls without manufacturing a messaging receipt.
pub(crate) struct PanelShellSubmission {
    origin: PanelShellOrigin,
    agents: Arc<AgentRegistry>,
    agent: Arc<AgentInstance>,
    snapshot: Result<Arc<ChannelShellSnapshot>, &'static str>,
}

enum PanelRefusal {
    Busy,
    PolicyBusy,
    Changed(&'static str),
}

impl PanelRefusal {
    fn stage(self) -> &'static str {
        match self {
            Self::Busy => "account busy",
            Self::PolicyBusy => "policy busy",
            Self::Changed(stage) => stage,
        }
    }
}

// Only a read-only preflight can retry. Never retain a guard across an await
// or retry a submission or a publication, even if its delivery is uncertain.
async fn check_panel_authority(
    mut check: impl FnMut() -> Result<(), PanelRefusal>,
) -> Result<(), &'static str> {
    for delay in [1, 2, 4, 8] {
        match check() {
            Err(PanelRefusal::Busy | PanelRefusal::PolicyBusy) => {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await
            }
            result => return result.map_err(PanelRefusal::stage),
        }
    }
    check().map_err(PanelRefusal::stage)
}

impl PanelShellSubmission {
    pub(super) fn capture(
        request: &RunRequest,
        agent: &Arc<AgentInstance>,
        snapshot: Option<Arc<ChannelShellSnapshot>>,
    ) -> Option<Arc<Self>> {
        let (origin, owners) = paired_shell_owners_for_run(request)?;
        let snapshot = snapshot.ok_or("session snapshot").and_then(|snapshot| {
            if !snapshot
                .policy
                .panel
                .as_ref()
                .is_some_and(|(key, ..)| *key == origin.ingress())
            {
                return Err("origin");
            }
            if !Arc::ptr_eq(&snapshot.policy.config, &owners.config) {
                return Err("policy owner");
            }
            if !Arc::ptr_eq(&owners.sessions, &agent.session_store()) {
                return Err("session store");
            }
            Ok(snapshot)
        });
        Some(Arc::new(Self {
            origin,
            agents: owners.agents,
            agent: agent.clone(),
            snapshot,
        }))
    }

    pub(crate) async fn preflight(&self) -> Result<(), &'static str> {
        // Use the same queue without extending the read-only backoff budget.
        check_panel_authority(|| {
            let _turn = self
                .origin
                .shell_queue()
                .try_lock()
                .map_err(|_| PanelRefusal::Busy)?;
            self.try_admit(|| ())
        })
        .await
    }

    pub(crate) fn admit<T>(&self, apply: impl FnOnce() -> T) -> Result<T, &'static str> {
        self.try_admit(apply).map_err(PanelRefusal::stage)
    }

    fn try_admit<T>(&self, apply: impl FnOnce() -> T) -> Result<T, PanelRefusal> {
        use PanelRefusal::Changed;
        let snapshot = self.snapshot.as_ref().map_err(|stage| Changed(stage))?;
        let _session = snapshot
            .session
            .try_pin_for_panel(self.origin.user_id())
            .ok_or(Changed("session or membership"))?;
        let _policy = snapshot.policy.pin()?;
        let _agent = self
            .agents
            .try_shell_agent_guard(&self.agent)
            .map_err(|_| Changed("agent"))?;
        let account = self
            .origin
            .try_effect_guard()
            .map_err(|error| match error {
                ShellEffectDenied::Busy => PanelRefusal::Busy,
                _ => Changed("connection or account"),
            })?;
        account.role_at_effect().ok_or(Changed("account expiry"))?;
        Ok(apply())
    }
}

impl crate::sandbox::context::ShellSubmission for PanelShellSubmission {
    fn panel_shell_queue(&self) -> Option<&Arc<tokio::sync::Mutex<()>>> {
        Some(self.origin.shell_queue())
    }

    fn submit(&self, send: Box<dyn FnOnce() + '_>) {
        let _ = self.admit(send);
    }
}

/// Extra restriction for ordinary Bash calls from an authenticated channel.
/// This carries no Panel device authority and cannot start an interactive job.
pub(crate) struct ShellIngress {
    receipt: crate::gateway::channel_registry::binding::ingress::IngressReceipt,
    scope: Arc<ShellReplyScope>,
}

// The shared receipt owns only the scope, never another copy of itself.
pub(crate) struct ShellReplyScope {
    policy: Option<Arc<ChannelShellSnapshot>>,
    agent: Arc<AgentInstance>,
    registry: Option<std::sync::Weak<crate::gateway::channel_registry::ChannelRegistry>>,
    session: SessionKey,
}

impl crate::sandbox::context::ShellSubmission for ShellIngress {
    fn submit(&self, send: Box<dyn FnOnce() + '_>) {
        let _ = self.admit(send);
    }

    fn matches_channel_destination(&self, channel: &str, conversation: &str) -> bool {
        let crate::gateway::inbound_router::BoundRoute::Authorized(context) =
            self.receipt.route.as_ref()
        else {
            return false;
        };
        context.reply_route.channel_id.as_str() == channel
            && context.reply_route.conversation_id.as_str() == conversation
    }
}

impl ShellIngress {
    #[cfg(test)]
    pub(crate) fn capture_for_test(
        agent: &Arc<AgentInstance>,
        session: &SessionKey,
        registry: &Arc<crate::gateway::channel_registry::ChannelRegistry>,
        pin: crate::gateway::session_store::file_backend::ChannelShellSession,
    ) -> Option<Arc<Self>> {
        let config = crate::Config::default();
        let tier = config.policies.exec_tier;
        let permissions = config.policies.tool_permissions.clone();
        let policy = ChannelShellPolicy::new(&Arc::new(RwLock::new(config)), tier, permissions);
        let snapshot = Arc::new(ChannelShellSnapshot {
            policy,
            session: pin,
        });
        Self::capture(Some(snapshot), agent, session, Some(registry))
    }

    pub(super) fn capture(
        policy: Option<Arc<ChannelShellSnapshot>>,
        agent: &Arc<AgentInstance>,
        session: &SessionKey,
        registry: Option<&Arc<crate::gateway::channel_registry::ChannelRegistry>>,
    ) -> Option<Arc<Self>> {
        let receipt = crate::gateway::inbound_router::current_ingress_receipt()?;
        Some(Arc::new(Self {
            receipt,
            scope: Arc::new(ShellReplyScope {
                policy,
                agent: agent.clone(),
                registry: registry.map(Arc::downgrade),
                session: session.clone(),
            }),
        }))
    }

    pub(crate) fn bind_replies(&self) -> Option<()> {
        let original = self.receipt.shell_scope.get_or_init(|| self.scope.clone());
        Arc::ptr_eq(original, &self.scope).then_some(())
    }

    pub(crate) fn for_reply(
        receipt: crate::gateway::channel_registry::binding::ingress::IngressReceipt,
        scope: Arc<ShellReplyScope>,
    ) -> crate::event::global_bus::LiveDelivery {
        crate::event::global_bus::LiveDelivery::new(Arc::new(Self { receipt, scope }))
    }

    pub(crate) fn receipt(
        &self,
    ) -> &crate::gateway::channel_registry::binding::ingress::IngressReceipt {
        &self.receipt
    }

    pub(crate) fn admit<T>(&self, apply: impl FnOnce() -> T) -> Option<T> {
        let snapshot = self.scope.policy.as_ref()?;
        let _session = snapshot.session.try_pin()?;
        snapshot.policy.with_current(|| {
            self.scope
                .registry
                .as_ref()?
                .upgrade()?
                .with_shell_ingress(&self.receipt, &self.scope.session, |router| {
                    let agents = router.agent_registry.as_ref()?;
                    let _agent = agents.try_shell_agent_guard(&self.scope.agent).ok()?;
                    Some(apply())
                })?
        })
    }
}

/// This is a binding to live owners, not a snapshot granting permission.
/// In particular no role, session tier, or merged tool permission is cached.
#[derive(Clone)]
pub(crate) struct PairedShellRoute {
    pub(super) run_id: String,
    pub(super) native_offer: Arc<std::sync::OnceLock<super::shell_native::NativeOffer>>,
    pub(super) origin: PanelShellOrigin,
    requested_tier: Option<crate::config::types::policies::ExecTier>,
    pub(super) agents: Arc<AgentRegistry>,
    pub(super) agent: Arc<AgentInstance>,
    pub(super) config: Arc<RwLock<crate::Config>>,
    pub(super) agent_manager: Arc<crate::AgentManager>,
    pub(super) store: Arc<dyn SessionStore>,
    pub(super) sandbox: Arc<dyn Sandbox>,
    pub(super) session: SessionKey,
}

impl PairedShellRoute {
    fn native_origin(&self, binding: &Binding) -> VerifiedOrigin {
        VerifiedOrigin {
            requester: self.origin.user_id().to_owned(),
            session: self.session.to_key_string(),
            ingress: self.origin.ingress(),
            device: binding.key.installation,
            operator: binding.operator_id.clone(),
        }
    }
    pub(super) fn for_turn(request: &RunRequest, agent: Arc<AgentInstance>) -> Option<Self> {
        let (origin, owners) = paired_shell_owners_for_run(request)?;
        // Overlays and project overrides have additional mutable owners.
        // An otherwise valid origin does not establish authority over them.
        if request.is_resume()
            || is_unattended(&request.metadata)
            || request.telecom_public.is_some()
            || request.telecom_authority.is_some()
            || request.workspace_override.is_some()
            || request.metadata.contains_key(RESUME_TIER_CEILING_KEY)
            || request.metadata.contains_key(CHANNEL_TOOL_PERMISSIONS_KEY)
            || request
                .metadata
                .contains_key(crate::gateway::btw::BTW_METADATA_KEY)
            || !slash_skill_scope::pregrant_from_metadata(&request.metadata).is_empty()
            || !matches!(request.session_key, SessionKey::Main { .. })
            || request.session_key.agent_id() != agent.id()
            || super::run_loop::request_scope(request)
                != Some(crate::scope::ScopeAttribution::personal(origin.user_id()))
            || !Arc::ptr_eq(&owners.sessions, &agent.session_store())
        {
            return None;
        }
        let requested_tier = match request.metadata.get(EXEC_TIER_SESSION_KEY) {
            Some(value) => Some(crate::config::types::policies::ExecTier::from_id(value)?),
            None => None,
        };
        Some(Self {
            run_id: request.run_id.clone(),
            native_offer: Arc::default(),
            origin,
            requested_tier,
            agents: owners.agents,
            agent,
            config: owners.config,
            agent_manager: owners.agent_manager,
            store: owners.sessions,
            sandbox: owners.sandbox,
            session: request.session_key.clone(),
        })
    }

    pub(crate) fn terminal_adapters(
        &self,
    ) -> Vec<aleph_sandbox_provider_ipc::capabilities::TerminalAdapter> {
        self.sandbox.terminal_adapters()
    }

    pub(crate) fn can_offer_git(&self) -> bool {
        self.store.supports_shell_session_guard()
            && self.sandbox.can_run_git(self.agent.workspace())
            && self
                .agent
                .workspace()
                .join(".git")
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir())
    }

    pub(super) fn same_owners(&self, current: &Self) -> bool {
        self.origin.same_connection(&current.origin)
            && Arc::ptr_eq(&self.agents, &current.agents)
            && Arc::ptr_eq(&self.agent, &current.agent)
            && Arc::ptr_eq(&self.config, &current.config)
            && Arc::ptr_eq(&self.agent_manager, &current.agent_manager)
            && Arc::ptr_eq(&self.store, &current.store)
            && Arc::ptr_eq(&self.sandbox, &current.sandbox)
            && self.session == current.session
    }

    pub(super) async fn session_guard(
        &self,
        expected: Option<&ShellSessionIdentity>,
    ) -> Result<ShellSessionGuard, ShellEffectDenied> {
        let guard = self
            .store
            .prepare_shell_session(&self.session, expected)
            .await
            .map_err(|_| ShellEffectDenied::Stale)?
            .ok_or(ShellEffectDenied::Stale)?;
        if expected.is_none() && self.requested_tier.is_some() {
            // A first-turn selection is usable only after Core has persisted it.
            let stored = super::turn_permissions::stored_exec_tier(self.check_session(&guard)?)
                .map_err(|_| ShellEffectDenied::Stale)?;
            if stored != self.requested_tier {
                return Err(ShellEffectDenied::Stale);
            }
        }
        Ok(guard)
    }

    pub(super) fn check_session<'a>(
        &self,
        session: &'a ShellSessionGuard,
    ) -> Result<&'a crate::gateway::session_store::types::SessionMetadata, ShellEffectDenied> {
        let metadata = session.metadata().ok_or(ShellEffectDenied::Stale)?;
        let user = self.origin.user_id();
        let scope = crate::scope::ScopeAttribution::from_persisted(
            metadata.owner_user_id.as_deref(),
            metadata.scope_id.as_deref(),
        );
        if metadata.agent_id != self.agent.id()
            || scope != Some(crate::scope::ScopeAttribution::personal(user))
            || !crate::gateway::visibility::session_visible_to(metadata, user)
            || !agent_admits_user(self.agent.config().allowed_users.as_deref(), Some(user))
            || metadata
                .identity_meta
                .as_ref()
                .is_some_and(|identity| identity.custom.contains_key("project_root"))
        {
            return Err(ShellEffectDenied::Stale);
        }
        Ok(metadata)
    }
}

/// Owners are pinned once at job creation and compared with each later turn.
pub(crate) struct ShellAuthority {
    route: PairedShellRoute,
    session: ShellSessionIdentity,
    workspace: crate::sandbox::ShellWorkspace,
    facade: Arc<crate::capability::zahir_facade::ZahirFacade>,
    lease: crate::capability::facade::BackendLease,
    original: PermissionAction,
    policy_epoch: u64,
    deadline: std::time::Instant,
}

/// Not transferable beyond the current action or its approval deadline.
pub(crate) struct Attempt<'a> {
    authority: &'a ShellAuthority,
    session: ShellSessionGuard,
    effect: ShellEffect,
    cancellation: &'a tokio_util::sync::CancellationToken,
    deadline: std::time::Instant,
    current: PermissionAction,
    approved: bool,
}

pub(super) struct WorkspaceRule<'a> {
    pub(super) authority: &'a ShellAuthority,
    pub(super) service: &'a crate::tools::ScopedToolService,
    pub(super) cancel: &'a tokio_util::sync::CancellationToken,
}

#[async_trait::async_trait]
impl crate::sandbox::exec_approval::gate::ApprovalPublication for WorkspaceRule<'_> {
    async fn publish<'a>(&'a self, send: Box<dyn FnOnce() + Send + 'a>) {
        let Ok(attempt) = self.authority.admission(self.service, self.cancel).await else {
            return;
        };
        let mut send = Some(send);
        let _ = retry_admission(|| {
            attempt.with_authority(None, |_, _| {
                send.take().expect("one workspace confirmation")();
                Ok(Ok(()))
            })
        })
        .await;
    }
}

impl ShellAuthority {
    pub(crate) async fn bind(
        service: &crate::tools::ScopedToolService,
        deadline: std::time::Instant,
    ) -> Result<Self, ShellEffectDenied> {
        let route = service.shell_route()?.clone();
        let (facade, lease) = service.capture_paired_shell()?;
        let original = service.original_shell_permission();
        let policy_epoch = route
            .config
            .read()
            .await
            .policies
            .shell_epoch(route.origin.ingress());
        let path = route.agent.workspace().to_owned();
        let workspace =
            tokio::task::spawn_blocking(move || crate::sandbox::ShellWorkspace::pin(&path))
                .await
                .map_err(|_| ShellEffectDenied::Stale)?
                .map_err(|_| ShellEffectDenied::Stale)?;
        let session = route.session_guard(None).await?;
        route.check_session(&session)?;
        let identity = session.identity().clone();
        drop(session);
        Ok(Self {
            route,
            session: identity,
            workspace,
            facade,
            lease,
            original,
            policy_epoch,
            deadline,
        })
    }

    pub(super) fn same_route(&self, service: &crate::tools::ScopedToolService) -> bool {
        service
            .shell_route()
            .is_ok_and(|current| self.route.same_owners(current))
    }

    pub(crate) fn workspace(&self) -> &crate::sandbox::ShellWorkspace {
        &self.workspace
    }
    pub(crate) fn sandbox(&self) -> &Arc<dyn Sandbox> {
        &self.route.sandbox
    }

    pub(super) async fn prepare_start<'a>(
        &'a self,
        service: &crate::tools::ScopedToolService,
        launch: &crate::sandbox::provider::GitLaunch,
        interactive: bool,
        approval: &crate::approval::operator_requester::OperatorApprovalRequester,
        cancellation: &'a tokio_util::sync::CancellationToken,
    ) -> Result<Attempt<'a>, ShellEffectDenied> {
        self.prepare_effect(
            service,
            if interactive {
                "Start an interactive Git object type terminal"
            } else {
                "Start a read-only Git object type query"
            }
            .to_owned(),
            if interactive {
                ShellEffect::InteractiveLaunch
            } else {
                ShellEffect::Launch
            },
            None,
            approval,
            cancellation,
            || launch.approval_guard().ok(),
        )
        .await
    }

    pub(super) async fn prepare<'a, G>(
        &'a self,
        service: &crate::tools::ScopedToolService,
        action: &crate::builtin_tools::bash_interaction::Interaction,
        enter: impl FnOnce() -> Option<G>,
        approval: &crate::approval::operator_requester::OperatorApprovalRequester,
        cancellation: &'a tokio_util::sync::CancellationToken,
    ) -> Result<Attempt<'a>, ShellEffectDenied> {
        use crate::builtin_tools::bash_interaction::Interaction;

        let (summary, effect) = match action {
            Interaction::Answer { id, .. } => (
                format!("Query one object type in Git job {id}"),
                ShellEffect::Write,
            ),
            Interaction::Close { id } => (
                format!("Close input to Git job {id}"),
                ShellEffect::FirstEof,
            ),
            Interaction::Input { id, .. } => (
                format!("Write one input frame to Git terminal {id}"),
                ShellEffect::Write,
            ),
            Interaction::Observe { id } => {
                (format!("Observe Git terminal {id}"), ShellEffect::Observe)
            }
            Interaction::Interrupt { id } => (
                format!("Interrupt Git terminal {id}"),
                ShellEffect::Interrupt,
            ),
            _ => return Err(ShellEffectDenied::UnverifiedPolicy),
        };
        self.prepare_effect(
            service,
            summary,
            effect,
            None,
            approval,
            cancellation,
            enter,
        )
        .await
    }

    pub(super) async fn check_native_origin(
        &self,
        service: &crate::tools::ScopedToolService,
        binding: &Binding,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<VerifiedOrigin, ShellEffectDenied> {
        let mut admission = self.admission(service, cancellation).await?;
        admission.effect = ShellEffect::Native;
        admission.current = service.shell_effect_permission(ShellEffect::Native);
        admission.with_authority(Some(binding), |_, _| Ok(self.route.native_origin(binding)))
    }
    pub(super) async fn authorize_native(
        &self,
        service: &crate::tools::ScopedToolService,
        host: &crate::gateway::desktop_capability::ReadyShellHost,
        target: NativeTarget,
        binding: &Binding,
        approval: &crate::approval::operator_requester::OperatorApprovalRequester,
        cancellation: &tokio_util::sync::CancellationToken,
        wait: Option<&crate::tasks::coordination::store::guided::OnlineWait>,
    ) -> Result<aleph_desktop::shell_auth::NativeStatus, ShellEffectDenied> {
        let call =
            crate::approval::current_call_identity().ok_or(ShellEffectDenied::UnverifiedPolicy)?;
        let summary = target
            .approval_summary()
            .ok_or(ShellEffectDenied::UnverifiedPolicy)?;
        let origin = self
            .check_native_origin(service, binding, cancellation)
            .await?;
        let mut progress = super::shell_native::track_native(
            approval.guided_bus(),
            &self.route,
            host,
            binding,
            &target,
            &call,
            &origin,
            self.deadline,
            cancellation,
            wait,
        )
        .await?;
        use aleph_desktop::shell_auth::{NativeRequest, NativeStatus};
        if matches!(target.operation, NativeRequest::Install(_)) {
            let inventory = tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(ShellEffectDenied::Expired),
                result = tokio::time::timeout_at(self.deadline.into(), host.install_inventory(self.route.origin.user_id(), &target)) =>
                    result.map_err(|_| ShellEffectDenied::Expired)?,
            };
            match inventory {
                Ok(Some((operator, proof))) => {
                    {
                        let _claim = match &progress {
                            Some(p) => Some(p.pending_submission().await?),
                            None => None,
                        };
                        let mut admission = self.admission(service, cancellation).await?;
                        admission.effect = ShellEffect::Native;
                        admission.current = service.shell_effect_permission(ShellEffect::Native);
                        admission.with_authority(Some(binding), |_, account| {
                            host.settle_inventory(
                                self.route.origin.user_id(),
                                &target,
                                &operator,
                                &proof,
                                || {
                                    if let Some(p) = &progress {
                                        p.verified_preflight(account)?;
                                    }
                                    Ok(())
                                },
                            )
                            .ok_or(ShellEffectDenied::Stale)?
                        })?;
                    }
                    if let Some(p) = progress {
                        p.deliver_verified().await?;
                    }
                    return Ok(NativeStatus::Verified);
                }
                Ok(None) => {}
                Err(status) => return Ok(status),
            }
        }
        loop {
            match self
                .prepare_effect(
                    service,
                    summary.clone(),
                    ShellEffect::Native,
                    Some((binding, host, progress.as_ref())),
                    approval,
                    cancellation,
                    || Some(()),
                )
                .await
            {
                Ok(attempt) => return attempt.native(host, target, binding, call, progress).await,
                Err(ShellEffectDenied::ApprovalRequired) if progress.is_some() => {
                    progress
                        .as_mut()
                        .unwrap()
                        .reapply(self, service, binding, self.deadline)
                        .await?;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Check hard denials before either a sandbox rule or a tool permission can ask.
    pub(super) async fn check_before_approval(
        &self,
        service: &crate::tools::ScopedToolService,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<bool, ShellEffectDenied> {
        let attempt = self.admission(service, cancellation).await?;
        retry_admission(|| attempt.with_authority(None, |needs, _| Ok(Ok(needs)))).await
    }

    async fn admission<'a>(
        &'a self,
        service: &crate::tools::ScopedToolService,
        cancellation: &'a tokio_util::sync::CancellationToken,
    ) -> Result<Attempt<'a>, ShellEffectDenied> {
        if !self.route.same_owners(service.shell_route()?) {
            return Err(ShellEffectDenied::Stale);
        }
        let (facade, lease) = service.capture_paired_shell()?;
        if !Arc::ptr_eq(&self.facade, &facade) || self.lease != lease {
            return Err(ShellEffectDenied::Stale);
        }
        let current = service.original_shell_permission();
        let deadline = self.deadline;
        let attempt = Attempt {
            authority: self,
            session: self.route.session_guard(Some(&self.session)).await?,
            effect: ShellEffect::Launch,
            cancellation,
            deadline,
            current,
            approved: false,
        };
        Ok(attempt)
    }

    async fn prepare_effect<'a, G>(
        &'a self,
        service: &crate::tools::ScopedToolService,
        summary: String,
        effect: ShellEffect,
        native: Option<(
            &Binding,
            &crate::gateway::desktop_capability::ReadyShellHost,
            Option<&super::shell_native::NativeProgress>,
        )>,
        approval: &crate::approval::operator_requester::OperatorApprovalRequester,
        cancellation: &'a tokio_util::sync::CancellationToken,
        enter: impl FnOnce() -> Option<G>,
    ) -> Result<Attempt<'a>, ShellEffectDenied> {
        use crate::sandbox::exec_approval::{
            gate::record_gate_decision, ApprovalAction, ApprovalOutcome,
        };
        let mut admission = self.admission(service, cancellation).await?;
        admission.effect = effect;
        admission.current = service.shell_effect_permission(effect);
        let current = admission.current;
        let deadline = self.deadline.min(
            std::time::Instant::now()
                + crate::approval::operator_requester::OperatorApprovalRequester::ONCE_WINDOW,
        );
        let card = ApprovalAction::for_shell_effect(summary);
        let mut enter = Some(enter);
        let pending = retry_admission(|| {
            admission.with_authority(native.map(|(binding, _, _)| binding), |needs, _| {
                if !needs && native.is_none() {
                    return Ok(Ok(None));
                }
                let mut publish = || {
                    approval
                        .begin_scoped_operator_once(
                            &card,
                            cancellation.clone(),
                            deadline.into(),
                            enter.take().expect("one approval publication"),
                            native.and_then(|(_, _, progress)| progress.map(|p| p.id)),
                        )
                        .map(Some)
                        .map_err(|_| ShellEffectDenied::ApprovalRequired)
                };
                use crate::gateway::desktop_capability::provider::NativeAdmissionError;
                match native {
                    Some((_, host, _)) => {
                        host.publish_approval(publish).map_err(|error| match error {
                            NativeAdmissionError::Busy => ShellEffectDenied::Busy,
                            NativeAdmissionError::Stale => ShellEffectDenied::Stale,
                        })
                    }
                    None => Ok(publish()),
                }
            })
        })
        .await?;
        let Some(pending) = pending else {
            return Ok(admission);
        };
        drop(admission);
        let (decision, refused) = match native {
            Some((_, _, Some(progress))) => {
                let _card = crate::gateway::handlers::exec_approvals::guided::publish(
                    progress.id,
                    progress.coordinator.clone(),
                    pending.guided_registration(),
                )
                .map_err(|_| ShellEffectDenied::Stale)?;
                pending
                    .wait_guided(|| {
                        if progress.stop(true, false).is_err() {
                            tracing::warn!("Could not record queued operator refusal");
                        }
                    })
                    .await
            }
            _ => pending.wait_with_refusal().await,
        };
        if decision.outcome != ApprovalOutcome::Approved {
            if let Some((_, _, Some(progress))) = native {
                progress.stop(refused, cancellation.is_cancelled())?;
            }
            return Err(ShellEffectDenied::ApprovalRequired);
        }
        record_gate_decision(&card, &decision).await;
        Ok(Attempt {
            authority: self,
            session: self.route.session_guard(Some(&self.session)).await?,
            cancellation,
            deadline,
            current,
            effect,
            approved: true,
        })
    }
}

/// A completed Git effect can only be followed by a checked result publication.
/// No session guard is retained across the provider wait.
pub(super) struct GitPublication<'a> {
    effect: ShellEffect,
    authority: &'a ShellAuthority,
    cancellation: &'a tokio_util::sync::CancellationToken,
    deadline: std::time::Instant,
    current: PermissionAction,
    approved: bool,
}

impl GitPublication<'_> {
    pub(super) async fn publish<T>(
        self,
        publish: impl FnOnce() -> Result<T, ShellEffectDenied>,
    ) -> Result<T, ShellEffectDenied> {
        let authority = self.authority;
        let attempt = Attempt {
            authority,
            session: authority
                .route
                .session_guard(Some(&authority.session))
                .await?,
            cancellation: self.cancellation,
            deadline: self.deadline,
            current: self.current,
            effect: self.effect,
            approved: self.approved,
        };
        let mut publish = Some(publish);
        retry_admission(|| {
            attempt.check_and_apply(None, || Ok(publish.take().expect("single publication")()))
        })
        .await
    }
}

pub(crate) struct NativeAttempt<'a> {
    pub(crate) id: uuid::Uuid,
    authority: &'a ShellAuthority,
    cancellation: &'a tokio_util::sync::CancellationToken,
    deadline: std::time::Instant,
    current: PermissionAction,
    effect: ShellEffect,
    approved: bool,
    host: &'a crate::gateway::desktop_capability::ReadyShellHost,
    binding: &'a Binding,
    progress: Option<super::shell_native::NativeProgress>,
}
impl NativeAttempt<'_> {
    pub(crate) async fn execute(
        self,
        request: NativeHandoffRequest,
    ) -> Result<crate::approval::guided::coordinator::Receipt, ShellEffectDenied> {
        use crate::approval::guided::coordinator::Receipt;
        use crate::gateway::desktop_capability::prepare_native;
        let Self {
            id,
            authority,
            cancellation,
            deadline,
            current,
            effect,
            approved,
            host,
            binding,
            progress,
        } = self;
        let route = &authority.route;
        let receipt = |decision, submitted| Receipt {
            attempt_id: id,
            decision,
            submitted,
            evidence: (decision == NativeStatus::Verified)
                .then(|| format!("native-observation/{id}")),
        };
        use aleph_desktop::shell_auth::NativeStatus;
        let recheck = || async {
            Ok::<_, ShellEffectDenied>(Attempt {
                authority,
                session: route.session_guard(Some(&authority.session)).await?,
                cancellation,
                deadline,
                current,
                effect,
                approved,
            })
        };
        let handoff_cancel = progress
            .as_ref()
            .map_or_else(|| cancellation.child_token(), |p| p.handoff_cancel());
        let stopped = |status| {
            if let Some(p) = &progress {
                p.stop(false, handoff_cancel.is_cancelled())?;
            }
            Ok(receipt(status, false))
        };
        let pending =
            match prepare_native(host, request, deadline.into(), handoff_cancel.clone()).await {
                Ok(ready) => ready,
                Err(status) => return stopped(status),
            };
        let waiting = match recheck()
            .await?
            .commit_native(binding, || Ok(pending.begin()))?
        {
            Ok(waiting) => waiting,
            Err(status) => return stopped(status),
        };
        let mut ready = match waiting.wait_for_decision().await {
            Ok(ready) => ready,
            Err((status, refused)) => {
                if let Some(p) = &progress {
                    p.stop(
                        refused,
                        status == NativeStatus::Denied && std::time::Instant::now() < deadline,
                    )?;
                }
                return Ok(receipt(status, false));
            }
        };
        let submitted = ready.requires_release();
        if submitted {
            if let Some(p) = &progress {
                let _claim = p.pending_submission().await?;
                recheck()
                    .await?
                    .with_native_origin(binding, |_, account| p.submitted(account))?;
            }
            recheck().await?.commit_native(binding, || {
                ready
                    .try_release()
                    .then_some(())
                    .ok_or(ShellEffectDenied::Stale)
            })?;
        }
        let proof = match ready.observe().await {
            Ok(proof) => proof,
            Err(status) => {
                if let Some(p) = &progress {
                    let refused = status == NativeStatus::Denied;
                    p.stop(refused, !refused && cancellation.is_cancelled())?;
                }
                return Ok(receipt(status, submitted));
            }
        };
        if !submitted {
            if let Some(p) = progress {
                let status = {
                    let _claim = p.pending_submission().await?;
                    recheck().await?.with_native_origin(binding, |_, account| {
                        proof.publish_after(|| {
                            if cancellation.is_cancelled() {
                                return Ok(false);
                            }
                            p.verified_preflight(account)?;
                            Ok(true)
                        })
                    })?
                };
                if status == NativeStatus::Verified {
                    p.deliver_verified().await?;
                } else {
                    p.stop(false, cancellation.is_cancelled())?;
                }
                return Ok(receipt(status, false));
            }
        }
        // Publish under the same authority that allows the requester to resume.
        let result = recheck()
            .await
            .and_then(|current| current.commit_native(binding, || Ok(proof.publish())));
        let status = result.unwrap_or(NativeStatus::Unknown);
        if let Some(p) = progress {
            p.finish(status, cancellation.is_cancelled()).await?;
        }
        Ok(receipt(status, submitted))
    }
}

impl<'a> Attempt<'a> {
    /// Drop the session lock while the local operator responds. Neither the original
    /// approval nor this later handoff survives the original deadline.
    async fn native(
        self,
        host: &crate::gateway::desktop_capability::ReadyShellHost,
        target: NativeTarget,
        binding: &Binding,
        call: CallIdentity,
        progress: Option<super::shell_native::NativeProgress>,
    ) -> Result<aleph_desktop::shell_auth::NativeStatus, ShellEffectDenied> {
        let Self {
            authority,
            cancellation,
            deadline,
            current,
            effect,
            approved,
            ..
        } = self;
        if !approved || !target.valid() {
            return Err(ShellEffectDenied::UnverifiedPolicy);
        }
        let origin = self.with_native_origin(binding, |origin, _| Ok(origin))?;
        let grant = match &progress {
            Some(p) => {
                crate::approval::guided::LiveGrant::for_verified_origin(p.id, target, &origin, call)
            }
            None => crate::approval::guided::LiveGrant::new(target, origin, call),
        };
        let id = grant.action_id;
        let attempt = NativeAttempt {
            id,
            authority,
            cancellation,
            deadline,
            current,
            effect,
            approved,
            host,
            binding,
            progress,
        };
        let receipt = crate::approval::guided::coordinator::dispatch(attempt, grant)
            .await
            .map_err(|err| match err {
                crate::approval::guided::coordinator::GrantError::Dispatch(reason) => reason,
                _ => ShellEffectDenied::Stale,
            })?;
        tracing::debug!(attempt=%receipt.attempt_id,submitted=receipt.submitted,evidence=?receipt.evidence,"Native handoff settled");
        Ok(receipt.decision)
    }

    fn with_native_origin<T>(
        self,
        binding: &Binding,
        apply: impl FnOnce(VerifiedOrigin, &ShellAccountGuard<'_>) -> Result<T, ShellEffectDenied>,
    ) -> Result<T, ShellEffectDenied> {
        let route = &self.authority.route;
        self.with_authority(Some(binding), |needs, account| {
            if needs && !self.approved {
                return Err(ShellEffectDenied::ApprovalRequired);
            }
            apply(route.native_origin(binding), account)
        })
    }

    /// Consume the exclusive session reservation before the next host await.
    fn commit_native<T>(
        self,
        binding: &Binding,
        effect: impl FnOnce() -> Result<T, ShellEffectDenied>,
    ) -> Result<T, ShellEffectDenied> {
        self.check_and_apply(Some(binding), effect)
    }

    pub(super) async fn commit_git<T>(
        self,
        effect: impl FnOnce() -> Result<T, ShellEffectDenied>,
    ) -> Result<(T, GitPublication<'a>), ShellEffectDenied> {
        let mut effect = Some(effect);
        let value = retry_admission(|| {
            self.check_and_apply(None, || Ok(effect.take().expect("one effect")()))
        })
        .await?;
        Ok((
            value,
            GitPublication {
                authority: self.authority,
                cancellation: self.cancellation,
                deadline: self.deadline,
                current: self.current,
                effect: self.effect,
                approved: self.approved,
            },
        ))
    }

    fn check_and_apply<T>(
        &self,
        binding: Option<&Binding>,
        effect: impl FnOnce() -> Result<T, ShellEffectDenied>,
    ) -> Result<T, ShellEffectDenied> {
        self.with_authority(binding, |needs, _| {
            if needs && !self.approved {
                return Err(ShellEffectDenied::ApprovalRequired);
            }
            effect()
        })
    }

    fn with_authority<T>(
        &self,
        binding: Option<&Binding>,
        apply: impl FnOnce(bool, &ShellAccountGuard<'_>) -> Result<T, ShellEffectDenied>,
    ) -> Result<T, ShellEffectDenied> {
        let auth = self.authority;
        let route = &auth.route;
        let metadata = route.check_session(&self.session)?;
        let _archive = route
            .agent_manager
            .try_workspace_archive_guard()
            .map_err(|error| {
                if crate::utils::atomic_io::is_lock_contended(&error) {
                    ShellEffectDenied::Busy
                } else {
                    ShellEffectDenied::Stale
                }
            })?;
        let config = route
            .config
            .try_read()
            .map_err(|_| ShellEffectDenied::Busy)?;
        if config.policies.shell_epoch(route.origin.ingress()) != auth.policy_epoch {
            return Err(ShellEffectDenied::Stale);
        }
        let _agent = route.agents.try_shell_agent_guard(&route.agent)?;
        if !route.agent.is_tool_allowed("bash")
            || !auth
                .workspace
                .is_current(route.agent.workspace())
                .unwrap_or(false)
        {
            return Err(ShellEffectDenied::Stale);
        }
        let account = route.origin.try_effect_guard()?;
        let role = account.role_at_effect().ok_or(ShellEffectDenied::Expired)?;
        let live = super::turn_permissions::panel_shell_permission(
            &config,
            route.origin.ingress(),
            self.effect,
            metadata,
            &route.agent,
            role,
        )?;
        auth.facade.commit_shell_effect(&auth.lease, || {
            if self.cancellation.is_cancelled()
                || std::time::Instant::now() >= self.deadline
                || account.role_at_effect().is_none()
            {
                return Err(ShellEffectDenied::Expired);
            }
            let needs = require_permission([auth.original, self.current, live])?
                && self.effect != ShellEffect::Observe;
            let effect = || apply(needs, account.account());
            match binding {
                None => effect(),
                Some(binding) => account
                    .account()
                    .try_with_binding(binding, effect)
                    .map_err(|_| ShellEffectDenied::Stale)?,
            }
        })
    }
}

// Only retry lock acquisition. The inner result means the effect closure was
// entered, so even Busy from the actual operation is final.
async fn retry_admission<T>(
    mut check: impl FnMut() -> Result<Result<T, ShellEffectDenied>, ShellEffectDenied>,
) -> Result<T, ShellEffectDenied> {
    for delay in [1, 2, 4, 8] {
        match check() {
            Err(ShellEffectDenied::Busy) => {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await
            }
            other => return other?,
        }
    }
    check()?
}

fn require_permission(policies: [PermissionAction; 3]) -> Result<bool, ShellEffectDenied> {
    if policies.contains(&PermissionAction::Deny) {
        return Err(ShellEffectDenied::PolicyBlocked);
    }
    Ok(policies.contains(&PermissionAction::Ask))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn shell_policy_contention_only_rechecks_uncommitted_authority() {
        let mut checks = 0;
        let result = check_panel_authority(|| {
            checks += 1;
            match checks {
                1 => Err(PanelRefusal::PolicyBusy),
                2 => Err(PanelRefusal::Changed("policy")),
                _ => Ok(()),
            }
        })
        .await;
        assert_eq!(result, Err("policy"));
        assert_eq!(checks, 2);
        assert_eq!(
            check_panel_authority(|| Err(PanelRefusal::Busy)).await,
            Err("account busy")
        );
    }

    #[test]
    fn shell_channel_rechecks_global_policy_under_the_change_lock() {
        use crate::config::types::policies::ExecTier;
        let config = Arc::new(RwLock::new(crate::Config::default()));
        let expected = {
            let mut current = config.try_write().unwrap();
            current.policies.exec_tier = ExecTier::Auto;
            ChannelShellPolicy::new(
                &config,
                ExecTier::Auto,
                current.policies.tool_permissions.clone(),
            )
        };
        assert_eq!(
            expected.with_current(|| Some(config.try_write().is_err())),
            Some(true)
        );
        {
            let mut current = config.try_write().unwrap();
            assert!(matches!(expected.pin(), Err(PanelRefusal::PolicyBusy)));
            assert!(expected.with_current::<()>(|| panic!()).is_none());
            current.policies.exec_tier = ExecTier::Plan;
        }
        assert!(expected.with_current::<()>(|| panic!()).is_none());
        {
            let mut current = config.try_write().unwrap();
            current.policies.exec_tier = ExecTier::Auto;
            current
                .policies
                .tool_permissions
                .overrides
                .insert("bash".into(), PermissionAction::Deny);
        }
        assert!(expected.with_current::<()>(|| panic!()).is_none());
    }

    #[test]
    fn shell_policy_pending_approval_rechecks_only_its_ingress() {
        use crate::config::types::policies::{ExecTier, PanelIngress, ToolPermissionsConfig};
        let config = Arc::new(RwLock::new(crate::Config::default()));
        config.try_write().unwrap().policies.exec_tier = ExecTier::Ask;
        let expected =
            ChannelShellPolicy::new(&config, ExecTier::Ask, ToolPermissionsConfig::default())
                .for_panel(PanelIngress::DesktopIpc, None, 0);
        let mut denied = ToolPermissionsConfig::default();
        denied
            .overrides
            .insert("bash".into(), PermissionAction::Deny);
        config
            .try_write()
            .unwrap()
            .policies
            .panel_ingress
            .gateway_panel = Some(denied.clone());
        assert_eq!(expected.with_current(|| Some(true)), Some(true));
        config
            .try_write()
            .unwrap()
            .policies
            .panel_ingress
            .desktop_ipc = Some(denied);
        assert_eq!(expected.with_current(|| Some(true)), None);
        let mut restored = config.try_read().unwrap().policies.clone();
        restored.panel_ingress.desktop_ipc = None;
        restored.inherit_shell_epochs(&config.try_read().unwrap().policies);
        config.try_write().unwrap().policies = restored;
        assert_eq!(expected.with_current(|| Some(true)), None);
    }

    #[tokio::test]
    async fn shell_authority_rechecks_only_before_effect_entry() {
        use ShellEffectDenied::*;
        for denied in [Busy, Stale, PolicyBlocked] {
            let mut checks = 0;
            let mut calls = 0;
            let expected = usize::from(denied == Busy);
            let mut denied = Some(denied);
            let result = retry_admission(|| {
                checks += 1;
                if let Some(reason) = denied.take() {
                    return Err(reason);
                }
                calls += 1;
                Ok(Err::<(), _>(Busy))
            })
            .await;
            assert!(result.is_err());
            assert_eq!(calls, expected);
            assert_eq!(checks, expected + 1);
        }
    }

    #[test]
    fn shell_authority_denial_always_precedes_prompt() {
        use PermissionAction::*;
        for original in [Deny, Ask, Allow] {
            for current in [Deny, Ask, Allow] {
                for live in [Deny, Ask, Allow] {
                    let policies = [original, current, live];
                    let mut prompts = 0;
                    let mut writes = 0;
                    for approved in [false, true] {
                        match require_permission(policies) {
                            Ok(true) if !approved => prompts += 1,
                            Ok(_) => writes += 1,
                            Err(ShellEffectDenied::PolicyBlocked) => (),
                            other => panic!("unexpected result {other:?}"),
                        }
                    }
                    let expected = if policies.contains(&Deny) {
                        (0, 0)
                    } else if policies.contains(&Ask) {
                        (1, 1)
                    } else {
                        (0, 2)
                    };
                    assert_eq!((prompts, writes), expected, "{policies:?}");
                }
            }
        }
    }

    #[test]
    fn shell_authority_preserves_both_policy_decisions() {
        use PermissionAction::*;
        for (original, live, approved, allowed) in [
            (Deny, Allow, true, false),
            (Allow, Deny, true, false),
            (Deny, Ask, true, false),
            (Ask, Deny, true, false),
            (Ask, Allow, false, false),
            (Allow, Ask, false, false),
            (Ask, Ask, false, false),
            (Ask, Ask, true, true),
            (Allow, Allow, false, true),
        ] {
            let mut writes = 0;
            if require_permission([original, Allow, live]).is_ok_and(|needs| !needs || approved) {
                writes += 1;
            }
            assert_eq!(writes, usize::from(allowed));
        }
    }
}
