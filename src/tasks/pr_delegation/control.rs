//! Owner-only PR delegation management and the restricted conversation adapter.
use super::{
    domain::{valid_identifier, Binding, DelegationError as Error, Grant, Result},
    identity::{Action, Authority, Permit},
    store::Store,
    transition::{AttemptState, Change, Command, Outcome, Row, SendResult},
};
use crate::{
    capability::{
        backend::TOOL_NAMESPACE,
        descriptor::{CapabilityId, CapabilityKind},
        facade::Reference,
        ownership::{OwnerRef, VisibilityScope},
        policy_runtime::{CapabilityCallContext, ResourceUse},
        projection_host::{projection_host, ProjectionHost},
        provider::{ProviderHandle, ProviderId, ProviderLifecycle, ProviderTransport},
        special::{
            CapabilityDispatchError, CapabilityHandler, CapabilityHandlerCall, SpecialRegistration,
        },
        special_dispatch::{CapabilityInvocationOrigin, DOMAIN_TOOL_CALL},
    },
    gateway::{
        caller_identity::{current_caller_conn_id, current_session_control_user},
        handoff::AdmittedTurn,
    },
    scope::{current_scope, ScopeAttribution},
    sync_primitives::{Arc, KeyedAsyncLocks, Mutex},
    tools::turn_context::current_turn_context,
};
use aleph_protocol::pr_delegation::{
    AgentBinding, Attempt, Control as Button, DelegationId, Details, Draft, Operation, OperationId,
    Phase, Preset, Reason, Reply, Terms, Version::V1, View,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const TTL_MS: i64 = 300_000;
const NAME: &str = "pr_delegation_control";

tokio::task_local! {
    // Only the direct management dispatch scopes this receiver. Its sender belongs to
    // one authenticated transport lifetime, even when the peer address is reused.
    pub(crate) static MANAGEMENT_CONNECTION: watch::Receiver<()>;
}

#[derive(Clone)]
pub(crate) struct Caller {
    user: String,
    connection: String,
    lifetime: watch::Receiver<()>,
}

impl Caller {
    pub(super) fn current() -> Result<Self> {
        let user = current_session_control_user().ok_or(Error::ScopeMismatch)?;
        let connection = current_caller_conn_id()
            .filter(|s| !s.is_empty())
            .ok_or(Error::ScopeMismatch)?;
        let lifetime = MANAGEMENT_CONNECTION
            .try_with(Clone::clone)
            .map_err(|_| Error::ScopeMismatch)?;
        if AdmittedTurn::is_active()
            || current_turn_context().is_some()
            || DOMAIN_TOOL_CALL.try_with(|_| ()).is_ok()
            || current_scope() != Some(ScopeAttribution::personal(&user))
            || !matches!(lifetime.has_changed(), Ok(false))
        {
            return Err(Error::ScopeMismatch);
        }
        Ok(Self {
            user,
            connection,
            lifetime,
        })
    }
}

#[derive(Clone)]
struct Ticket {
    caller: Caller,
    handle: String,
    issued: Instant,
    created_at: i64,
    expires_at: i64,
    resume: Option<(DelegationId, u64)>,
    // None leaves a short-lived receipt for identical retries. Only the store owns the result.
    pending: Option<(Grant, Binding)>,
}

impl Ticket {
    fn live(&self, now: i64) -> bool {
        (self.created_at..self.expires_at).contains(&now)
            && self.issued.elapsed() < Duration::from_millis(TTL_MS as u64)
            && matches!(self.caller.lifetime.has_changed(), Ok(false))
    }

    fn same_connection(&self, caller: &Caller) -> bool {
        self.caller.user == caller.user
            && self.caller.connection == caller.connection
            && self.caller.lifetime.same_channel(&caller.lifetime)
    }
}

pub(crate) struct Control {
    store: Store,
    pub(super) sources: HashMap<String, Authority>,
    pub(super) owner: Option<std::sync::Weak<super::runtime::Exclusive>>,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    operations: KeyedAsyncLocks,
    restricted: std::sync::OnceLock<()>,
    accepting: tokio::sync::RwLock<bool>,
    tickets: Mutex<HashMap<(String, OperationId), Ticket>>,
}

impl Control {
    pub(super) fn new(
        store: Store,
        authorities: impl IntoIterator<Item = Authority>,
        clock: impl Fn() -> i64 + Send + Sync + 'static,
    ) -> Result<Self> {
        let mut sources = HashMap::new();
        for authority in authorities {
            let id = authority.source_id(&store)?.to_owned();
            if sources.insert(id, authority).is_some() {
                return Err(Error::Conflict);
            }
        }
        Ok(Self {
            store,
            sources,
            owner: None,
            clock: Arc::new(clock),
            operations: Default::default(),
            restricted: Default::default(),
            accepting: tokio::sync::RwLock::new(true),
            tickets: Default::default(),
        })
    }

    pub(super) fn restrict(&self) {
        let _ = self.restricted.set(());
    }

    pub(super) async fn drain(&self) {
        *self.accepting.write().await = false;
    }

    fn permits(&self, op: &Operation) -> bool {
        self.restricted.get().is_none()
            || matches!(
                op,
                Operation::Get { .. }
                    | Operation::List { .. }
                    | Operation::Lookup { .. }
                    | Operation::Revoke { .. }
                    | Operation::Pause { .. }
            )
    }

    fn creation_enabled(&self) -> bool {
        self.restricted.get().is_none()
            && self
                .owner
                .as_ref()
                .is_none_or(|weak| weak.upgrade().is_some_and(|owner| owner.enabled()))
    }

    fn presets(&self, user: &str) -> Vec<Preset> {
        let mut presets = Vec::new();
        if self.creation_enabled() {
            for source in self.sources.values() {
                // A retired or offline source must not hide other choices or owner controls.
                if let Ok(choices) = source.presets(user) {
                    presets.extend(choices);
                }
            }
            presets.sort_unstable();
        }
        presets
    }

    pub(super) fn source(&self, grant: &Grant) -> Result<&Authority> {
        self.sources
            .get(&grant.draft().source)
            .ok_or(Error::ScopeMismatch)
    }

    pub(crate) async fn invoke(&self, caller: Caller, op: Operation) -> Result<Reply> {
        if !self.permits(&op) {
            return Err(Error::Unavailable);
        }
        let _owner = self
            .owner
            .as_ref()
            .map(|owner| {
                owner
                    .upgrade()
                    .filter(|owner| owner.permits_control(&op))
                    .ok_or(Error::Unavailable)
            })
            .transpose()?;
        use Operation::*;
        let user = &caller.user;
        let id = match &op {
            List {
                include_presets, ..
            } => {
                let as_of = (self.clock)();
                let mut views = Vec::new();
                for row in self.store.list(user)? {
                    views.push(self.view(user, row, as_of, false).await?);
                }
                return Ok(Reply::List {
                    version: V1,
                    as_of,
                    views,
                    presets: include_presets.then(|| self.presets(user)),
                });
            }
            Get { delegation_id, .. } => {
                return self.detail(user, self.store.get(delegation_id)?).await
            }
            Lookup { operation_id, .. } => return self.lookup(user, operation_id).await,
            PreviewCreate { operation_id, .. }
            | PreviewResume { operation_id, .. }
            | ConfirmCreate { operation_id, .. }
            | ConfirmResume { operation_id, .. }
            | Pause { operation_id, .. }
            | Revoke { operation_id, .. } => operation_id.clone(),
        };
        if !valid_identifier(&id.0) {
            return Err(Error::InvalidTarget);
        }
        // Serialize retries without making a slow authorization block unrelated stops.
        let operation = self
            .operations
            .slot(&serde_json::to_string(&(user, &id))?)
            .lock_owned()
            .await;
        let key = (user.clone(), id.clone());
        let now = (self.clock)();
        let ticket = {
            let mut tickets = self.tickets.lock().map_err(|_| Error::Unavailable)?;
            tickets.retain(|_, t| t.live(now));
            tickets.get(&key).cloned()
        };
        let revoke = matches!(op, Revoke { .. });
        let row = match op {
            PreviewCreate { draft, .. } => {
                let grant = Grant::validate(draft, now)?;
                let binding = self.source(&grant)?.bind(user, &grant).await?;
                return self.preview(caller, id, grant, binding, None, ticket);
            }
            PreviewResume {
                delegation_id,
                control_version,
                ..
            } => {
                let row = self.store.get(&delegation_id)?;
                Permit::control(&self.store, &row, user)?;
                if row.control_version != control_version {
                    return Err(Error::Conflict);
                }
                row.can_resume(now)?;
                let permit = self
                    .source(&row.grant)?
                    .authorize(&row, Action::Resume(user))
                    .await?;
                let binding = permit.binding().ok_or(Error::ScopeMismatch)?.clone();
                return self.preview(caller, id, row.grant.clone(), binding, Some(&row), ticket);
            }
            Pause {
                delegation_id,
                control_version,
                ..
            }
            | Revoke {
                delegation_id,
                control_version,
                ..
            } => {
                if ticket.is_some() {
                    return Err(Error::Conflict);
                }
                let row = self.store.get(&delegation_id)?;
                Permit::control(&self.store, &row, user)?;
                projection(self.store.apply(
                    Change::Control {
                        principal: user.clone(),
                        op: id,
                        id: delegation_id,
                        version: control_version,
                        command: if revoke {
                            Command::Revoke
                        } else {
                            Command::Pause(Reason::Paused)
                        },
                    },
                    (self.clock)(),
                )?)?
            }
            ConfirmCreate { .. } | ConfirmResume { .. } => {
                let (handle, resume) = match op {
                    ConfirmCreate { handle, .. } => (handle, None),
                    ConfirmResume {
                        handle,
                        delegation_id,
                        control_version,
                        ..
                    } => (handle, Some((delegation_id, control_version))),
                    _ => unreachable!(),
                };
                let mut ticket = ticket
                    .filter(|t| {
                        t.same_connection(&caller) && t.handle == handle && t.resume == resume
                    })
                    .ok_or(Error::InvalidConfirmation)?;
                let Some((grant, binding)) = ticket.pending.take() else {
                    return self.lookup(user, &id).await;
                };
                let row = self
                    .source(&grant)?
                    .confirm(&grant, &binding, |conn| {
                        let now = (self.clock)();
                        if !ticket.live(now) {
                            return Err(Error::InvalidConfirmation);
                        }
                        let change = match resume {
                            Some((delegation, version)) => Change::Control {
                                principal: user.clone(),
                                op: id,
                                id: delegation,
                                version,
                                command: Command::Resume(binding.clone()),
                            },
                            None => Change::Confirm {
                                op: id,
                                grant: grant.clone(),
                                binding: binding.clone(),
                            },
                        };
                        projection(self.store.apply_locked(conn, change, now)?)
                    })
                    .await?;
                self.tickets
                    .lock()
                    .map_err(|_| Error::Unavailable)?
                    .insert(key, ticket);
                row
            }
            _ => unreachable!(),
        };
        drop(operation);
        self.detail(user, row).await
    }

    fn preview(
        &self,
        caller: Caller,
        id: OperationId,
        grant: Grant,
        binding: Binding,
        row: Option<&Row>,
        previous: Option<Ticket>,
    ) -> Result<Reply> {
        let now = (self.clock)();
        if self.store.lookup(&caller.user, &id)?.is_some() {
            return Err(Error::Conflict);
        }
        if grant.draft().deadline <= now {
            return Err(Error::InvalidDeadline);
        }
        let resume = row.map(|r| (r.id.clone(), r.control_version));
        let terms = terms(&grant, &binding, row, now);
        let ticket = match previous {
            Some(t)
                if t.resume == resume
                    && t.pending
                        .as_ref()
                        .is_some_and(|(g, b)| g.draft() == grant.draft() && b == &binding) =>
            {
                if !t.same_connection(&caller) || !t.live(now) {
                    return Err(Error::InvalidConfirmation);
                }
                t
            }
            Some(_) => return Err(Error::Conflict),
            None => Ticket {
                caller: caller.clone(),
                handle: Uuid::new_v4().to_string(),
                issued: Instant::now(),
                created_at: now,
                expires_at: now.saturating_add(TTL_MS).min(grant.draft().deadline),
                resume,
                pending: Some((grant, binding)),
            },
        };
        let reply = Reply::Preview {
            version: V1,
            operation_id: id.clone(),
            handle: ticket.handle.clone(),
            expires_at: ticket.expires_at,
            previous_agent: row.map(|r| agent(&r.binding)),
            terms,
        };
        self.tickets
            .lock()
            .map_err(|_| Error::Unavailable)?
            .insert((caller.user, id), ticket);
        Ok(reply)
    }

    async fn lookup(&self, user: &str, op: &OperationId) -> Result<Reply> {
        let id = self.store.lookup(user, op)?.ok_or(Error::NotFound)?;
        self.detail(user, self.store.get(&id)?).await
    }

    async fn detail(&self, user: &str, row: Row) -> Result<Reply> {
        let view = self.view(user, row, (self.clock)(), true).await?;
        Ok(Reply::Detail { version: V1, view })
    }

    async fn view(&self, user: &str, row: Row, now: i64, include_attempts: bool) -> Result<View> {
        Permit::control(&self.store, &row, user)?;
        let mut view = status(&row, now);
        if row.progress.terminal_at.is_none() {
            if row.phase() != Phase::Paused && now < row.grant.draft().deadline {
                view.available_actions.push(Button::Pause);
            }
            view.available_actions.push(Button::Revoke);
        }
        let Ok(source) = self.source(&row.grant) else {
            return Ok(view);
        };
        if self.creation_enabled()
            && row.can_resume(now).is_ok()
            && source.authorize(&row, Action::Resume(user)).await.is_ok()
        {
            view.available_actions.push(Button::Resume);
        }
        if let Ok(permit) = source.authorize(&row, Action::View(user)).await {
            let mut attempts = Vec::new();
            if include_attempts {
                for a in self.store.attempts(&row.id)? {
                    attempts.push(Attempt {
                        attempt_id: a.id,
                        admitted_at: a.admitted_at,
                        settled_at: a.settled_at,
                        kind: a.kind,
                        reason: match a.state {
                            AttemptState::Failed(r) | AttemptState::NotDispatched(r) => Some(r),
                            AttemptState::Send(SendResult::Unknown) => Some(Reason::UnknownOutcome),
                            _ => None,
                        },
                    });
                }
            }
            if permit.validate().is_ok() {
                let mut terms = terms(&row.grant, &row.binding, Some(&row), now);
                // Only a waiting row has a live plan. Resume previews still use the stored backoff.
                if view.phase != Phase::Waiting {
                    terms.last_planned_read = None;
                }
                let next_read = terms.last_planned_read.and(row.progress.next_read);
                let deadline = row.grant.draft().deadline;
                let stopped_at = row
                    .progress
                    .terminal_at
                    .map(|at| at.min(deadline))
                    .or((now >= deadline).then_some(deadline));
                // Bound the gap to the delegation's lifetime without claiming a new observation.
                let gap = row.progress.gap.and_then(|mut gap| {
                    if gap.end.is_none() {
                        gap.end = stopped_at;
                        if gap.end.is_some_and(|end| end < gap.start) {
                            return None;
                        }
                    }
                    Some(gap)
                });
                view.details = Some(Details {
                    terms,
                    confirmed_at: row.confirmed_at,
                    next_read,
                    observation: row.progress.observation,
                    gap,
                    attempts,
                });
            }
        }
        Ok(view)
    }
}

fn projection(outcome: Outcome) -> Result<Row> {
    match outcome {
        Outcome::Projection(row) => Ok(*row),
        _ => Err(Error::Conflict),
    }
}

fn agent(binding: &Binding) -> AgentBinding {
    let proof = &binding.record().handoff;
    AgentBinding {
        agent_id: proof.agent_id.clone(),
        revision: proof.revision,
    }
}

fn terms(grant: &Grant, binding: &Binding, row: Option<&Row>, now: i64) -> Terms {
    let draft = grant.draft();
    let b = binding.record();
    let reads_remaining = row.map_or(draft.read_limit, Row::remaining_reads);
    let interval_ms = grant.interval_ms();
    let next = row.map_or(Some(now), |r| r.progress.next_read);
    let last_planned_read = next
        .map(|n| n.max(now))
        .filter(|&first| {
            reads_remaining > 0
                && first < draft.deadline
                && row.is_none_or(|r| r.progress.terminal_at.is_none() && r.remaining_sends() > 0)
        })
        .map(|first| {
            let steps = ((draft.deadline - 1).saturating_sub(first) / interval_ms)
                .min(i64::from(reads_remaining - 1));
            first + steps * interval_ms
        });
    Terms {
        draft: draft.clone(),
        owner: b.principal.clone(),
        scope: b.scope.render(),
        agent: agent(binding),
        source_instance: b.source_instance.clone(),
        recipient: b.recipient.clone(),
        interval_ms,
        last_planned_read,
        reads_remaining,
        notifications_remaining: row.map_or(1, Row::remaining_sends),
    }
}

fn status(row: &Row, now: i64) -> View {
    View {
        delegation_id: row.id.clone(),
        control_version: row.control_version,
        as_of: now,
        phase: row.phase(),
        delivery: row.delivery(),
        reason: row.reason(),
        available_actions: Vec::new(),
        details: None,
    }
}

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ToolOperation {
    Draft { draft: Draft },
    Get { delegation_id: DelegationId },
}

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    Manage(Operation),
    Tool(ToolOperation),
}

impl Control {
    async fn tool(&self, context: &CapabilityCallContext, op: ToolOperation) -> Result<Reply> {
        let turn = current_turn_context().ok_or(Error::ScopeMismatch)?;
        let proof = AdmittedTurn::capture_tool(&turn.run_id, &turn.session_key)
            .ok_or(Error::ScopeMismatch)?;
        let user = &proof.owner_user_id;
        if turn.unattended
            || turn.run_id.is_empty()
            || context.principal() != Some(user.as_str())
            || !matches!(context.actor(),OwnerRef::Run(id) if id.0 == turn.run_id)
            || context.session_key() != Some(turn.session_key.to_key_string().as_str())
            || current_scope() != Some(ScopeAttribution::personal(user))
        {
            return Err(Error::ScopeMismatch);
        }
        let agents = proof.revalidate(None).await?;
        let now = (self.clock)();
        match op {
            ToolOperation::Draft { mut draft } => {
                draft.session = proof.chat_key.to_key_string();
                let grant = Grant::validate(draft, now)?;
                Ok(Reply::Draft {
                    version: V1,
                    draft: grant.draft().clone(),
                    panel: "Scheduled tasks / PR delegations".into(),
                })
            }
            ToolOperation::Get { delegation_id } => {
                let row = self.store.get(&delegation_id)?;
                let b = row.binding.record();
                if &b.principal != user
                    || b.scope != ScopeAttribution::personal(user).scope
                    || b.session != proof.chat_key.to_key_string()
                    || b.handoff.agent_id != proof.binding.agent_id
                    || b.handoff.revision != proof.binding.revision
                    || b.agent_stamp != agents.delegation_stamp(&proof.binding.agent_id).await
                {
                    return Err(Error::ScopeMismatch);
                }
                Ok(Reply::Detail {
                    version: V1,
                    view: status(&row, now),
                })
            }
        }
    }
}

pub(crate) fn failure(error: Error) -> Reply {
    let reason = match error {
        Error::ScopeMismatch | Error::NotFound => Reason::Forbidden,
        Error::InvalidConfirmation => Reason::InvalidConfirmation,
        Error::BindingChanged => Reason::BindingChanged,
        Error::InvalidBudget => Reason::BudgetExhausted,
        Error::InvalidDeadline => Reason::Expired,
        Error::InvalidTarget => Reason::InvalidDraft,
        Error::InvalidSnapshot => Reason::InvalidSnapshot,
        Error::ReadFailed { reason, .. } => reason,
        Error::Conflict => Reason::Conflict,
        Error::SimulationLimit => Reason::RateLimited,
        Error::Storage(_)
        | Error::InvalidRow
        | Error::Stopping
        | Error::StorageBusy
        | Error::Unavailable
        | Error::UnsupportedVersion => Reason::Unavailable,
    };
    Reply::Error {
        version: V1,
        reason,
    }
}

tokio::task_local! {
    // Special capabilities can also be invoked by other Core adapters. Only the
    // management adapter can attest this exact call, never a tool payload.
    static DIRECT_CALL: String;
}

#[async_trait]
impl CapabilityHandler for Control {
    async fn invoke(
        &self,
        input: Value,
        call: CapabilityHandlerCall,
        cancel: CancellationToken,
    ) -> std::result::Result<Value, CapabilityDispatchError> {
        let request = serde_json::from_value(input).map_err(|_| {
            CapabilityDispatchError::InvalidInput("invalid PR delegation request".into())
        })?;
        let accepting = self.accepting.read().await;
        if !*accepting {
            return Err(CapabilityDispatchError::Unavailable);
        }
        let context = call.context();
        let run = async {
            match request {
                Request::Manage(op) => {
                    let caller = Caller::current()?;
                    if !DIRECT_CALL
                        .try_with(|id| id == context.call_id())
                        .unwrap_or(false)
                        || context.actor() != &OwnerRef::Runtime
                        || context.session_key().is_some()
                        || context.principal() != Some(caller.user.as_str())
                        || context.connection_id() != Some(caller.connection.as_str())
                    {
                        return Err(Error::ScopeMismatch);
                    }
                    self.invoke(caller, op).await
                }
                Request::Tool(op) => self.tool(context, op).await,
            }
        };
        let result = tokio::select! {
            biased;
            _=cancel.cancelled()=>return Err(CapabilityDispatchError::Cancelled),
            result=run=>result,
        };
        serde_json::to_value(result.unwrap_or_else(failure))
            .map_err(|_| CapabilityDispatchError::Unavailable)
    }
}

fn capability_id() -> CapabilityId {
    CapabilityId {
        namespace: TOOL_NAMESPACE.into(),
        name: NAME.into(),
    }
}

pub(crate) fn mount(host: &ProjectionHost, control: Arc<Control>) -> Result<CapabilityId> {
    let schema = serde_json::to_value(schemars::schema_for!(Request))?;
    let descriptor = crate::capability::tool_adapters::descriptor(
        CapabilityKind::Task,
        &schema,
        capability_id(),
    );
    let provider = ProviderHandle::new(ProviderLifecycle::ready(
        ProviderId::new(NAME).expect("static provider ID"),
        ProviderTransport::InProcess,
    ));
    host.mount_runtime_specials(vec![SpecialRegistration::new(
        descriptor, schema, control, provider,
    )])
    .map_err(|_| Error::Unavailable)?;
    Ok(capability_id())
}

pub(crate) async fn invoke_rpc(op: Operation) -> Result<Reply> {
    invoke_on(
        projection_host().ok_or(Error::Unavailable)?,
        Request::Manage(op),
    )
    .await
}

pub(crate) async fn invoke_tool(op: ToolOperation) -> Result<Reply> {
    invoke_on(
        projection_host().ok_or(Error::Unavailable)?,
        Request::Tool(op),
    )
    .await
}

pub(super) async fn invoke_on(host: &ProjectionHost, request: Request) -> Result<Reply> {
    let call_id = Uuid::new_v4().to_string();
    let (context, origin) = match &request {
        Request::Manage(_) => (
            CapabilityCallContext::from_trusted_parts(
                OwnerRef::Runtime,
                current_session_control_user(),
                None,
                None,
                current_caller_conn_id(),
                call_id.clone(),
            ),
            CapabilityInvocationOrigin::GatewayDomain,
        ),
        Request::Tool(_) => (
            CapabilityCallContext::for_current_turn(call_id.clone()),
            CapabilityInvocationOrigin::CanonicalIngress,
        ),
    };
    let facade = host.facade();
    let lease = facade
        .resolve_special_for_call(
            &Reference {
                id: capability_id(),
                visibility: VisibilityScope::default(),
            },
            &context,
        )
        .map_err(|_| Error::Unavailable)?;
    // Avoid moving the facade's dispatch future through every nested caller scope.
    let dispatch = Box::pin(facade.invoke_special(
        &lease,
        serde_json::to_value(&request)?,
        CapabilityHandlerCall::new(context, Vec::new()),
        origin,
        ResourceUse::Existing,
        CancellationToken::new(),
    ));
    let value = match request {
        Request::Manage(_) => DIRECT_CALL.scope(call_id, dispatch).await,
        Request::Tool(_) => dispatch.await,
    }
    .map_err(|_| Error::Unavailable)?;
    Ok(serde_json::from_value(value)?)
}
