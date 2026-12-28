//! Live references only. SQLite owns decisions, revisions and delegation consumption.
use super::*;
use crate::approval::guided::coordinator::{
    delegable, Actor, Choice, Coordinator, Delegation, GrantError,
};
use crate::approval::guided::AuthorizationView;
use crate::gateway::event_bus::{GatewayEventBus, TopicEvent};
use crate::gateway::server::connection::dispatch::{current_panel_shell_origin, PanelShellOrigin};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, Weak},
    time::Duration,
};
use uuid::Uuid;

const VERSION: u64 = 1;
static LIVE: LazyLock<Mutex<HashMap<Uuid, Weak<Card>>>> = LazyLock::new(Default::default);

// These choices can only wake the original live call. They carry no execution authority.
static CHOICES: LazyLock<Mutex<HashMap<Uuid, Weak<Prompt>>>> = LazyLock::new(Default::default);

pub(crate) enum Answer {
    Reapply(Actor, tokio::sync::oneshot::Sender<()>),
    Device(Uuid),
    Cancel(Actor, tokio::sync::oneshot::Sender<()>),
}

pub(crate) struct Prompt {
    pub id: Uuid,
    pub revision: u64,
    pub requester: String,
    pub session: String,
    pub store: &'static crate::gateway::security::store::SecurityStore,
    pub bus: Arc<GatewayEventBus>,
    pub deadline: std::time::Instant,
    pub view: Value,
    pub reply: Mutex<Option<tokio::sync::oneshot::Sender<Answer>>>,
}

pub(crate) fn notify(
    bus: &GatewayEventBus,
    user: &str,
    session: &str,
    id: Uuid,
    revision: Option<u64>,
) {
    let frame = TopicEvent::new(
        "exec.native.changed",
        json!({"user_id":user,"session_key":session,"id":id,"revision":revision}),
    );
    if bus.publish_json(&frame).is_err() {
        tracing::warn!("Unable to publish guided authorization change");
    }
}

impl Prompt {
    fn visible(&self, origin: &PanelShellOrigin) -> Option<Actor> {
        let actor = origin.guided_actor()?;
        (actor.user() == self.requester
            && std::ptr::eq(origin.guided_store(), self.store)
            && self.deadline > std::time::Instant::now()
            && self.reply.lock().ok()?.is_some())
        .then_some(actor)
    }
    pub(crate) fn publish(mut self) -> (Arc<Self>, tokio::sync::oneshot::Receiver<Answer>) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.reply = Mutex::new(Some(tx));
        let prompt = Arc::new(self);
        CHOICES
            .lock()
            .unwrap()
            .insert(prompt.id, Arc::downgrade(&prompt));
        notify(
            &prompt.bus,
            &prompt.requester,
            &prompt.session,
            prompt.id,
            Some(prompt.revision),
        );
        (prompt, rx)
    }
}
impl Drop for Prompt {
    fn drop(&mut self) {
        CHOICES.lock().unwrap().remove(&self.id);
        notify(&self.bus, &self.requester, &self.session, self.id, None);
    }
}

pub(crate) struct Card {
    id: Uuid,
    coordinator: Arc<Coordinator<'static>>,
    approval: String,
    manager: Arc<ExecApprovalManager>,
    cancel: tokio_util::sync::CancellationToken,
    bus: Arc<GatewayEventBus>,
}

impl Card {
    fn changed(&self, revision: Option<u64>) {
        let i = self.coordinator.intent();
        let mut users = vec![&i.key.requester];
        if i.operator != i.key.requester {
            users.push(&i.operator);
        }
        for user in users {
            notify(&self.bus, user, &i.session, self.id, revision);
        }
    }
    fn resolve(&self, decision: ApprovalDecisionType) -> Result<(), GrantError> {
        self.manager
            .resolve(&self.approval, decision, None)
            .then_some(())
            .ok_or(GrantError::Stale)
    }
    async fn project_view(
        &self,
        origin: &PanelShellOrigin,
        sessions: &dyn SessionStore,
    ) -> Option<(Actor, AuthorizationView)> {
        if self.manager.get_pending(&self.approval).is_none()
            || !std::ptr::eq(self.coordinator.store(), origin.guided_store())
        {
            return None;
        }
        let intent = self.coordinator.intent();
        let key = SessionKey::from_key_string(&intent.session)?;
        let meta = sessions.get_metadata(&key).await.ok()??;
        let actor = origin.guided_actor()?;
        if actor.user() != intent.operator && !visibility::session_visible(&meta) {
            return None;
        }
        let view = self.coordinator.project_view(&actor, self.id).ok()?;
        Some((actor, view))
    }
}
impl Drop for Card {
    fn drop(&mut self) {
        LIVE.lock().unwrap().remove(&self.id);
        self.changed(None);
    }
}

pub(crate) fn publish(
    id: Uuid,
    coordinator: Arc<Coordinator<'static>>,
    (approval, manager, bus, cancel): (
        String,
        Arc<ExecApprovalManager>,
        Arc<GatewayEventBus>,
        tokio_util::sync::CancellationToken,
    ),
) -> Result<Arc<Card>, GrantError> {
    let ready = coordinator.ready_for_release(id, true)?;
    let card = Arc::new(Card {
        id,
        coordinator,
        approval,
        manager,
        bus,
        cancel,
    });
    LIVE.lock().unwrap().insert(id, Arc::downgrade(&card));
    card.changed(Some(0));
    if ready {
        card.resolve(ApprovalDecisionType::AllowOnce)?;
    }
    Ok(card)
}

pub(super) fn register(registry: &mut HandlerRegistry, sessions: Arc<dyn SessionStore>) {
    let handler = move |request| {
        let sessions = sessions.clone();
        async move { handle(request, &*sessions).await }
    };
    registry.register("exec.native.delegations.list", handler.clone());
    registry.register("exec.native.delegations.create", handler.clone());
    registry.register("exec.native.delegations.revoke", handler);
}

// The old once-only route cannot speak for two different people.
pub(super) fn legacy_visible(
    manager: &ExecApprovalManager,
    id: &str,
    attempt: Option<Uuid>,
) -> bool {
    let Some(attempt) = attempt else {
        return true;
    };
    let Some(card) = live(attempt) else {
        return false;
    };
    if !std::ptr::eq(manager, &*card.manager) || card.approval != id {
        return false;
    }
    let i = card.coordinator.intent();
    i.key.requester == i.operator
        && current_panel_shell_origin().is_some_and(|origin| {
            std::ptr::eq(origin.guided_store(), card.coordinator.store())
                && origin
                    .guided_actor()
                    .is_some_and(|actor| actor.user() == i.operator)
        })
}

#[test]
fn guided_legacy_visibility_fails_closed_before_publication() {
    let manager = ExecApprovalManager::new();
    assert!(!legacy_visible(&manager, "approval", Some(Uuid::new_v4())));
    assert!(legacy_visible(&manager, "approval", None));
}

pub(super) fn requested(req: &JsonRpcRequest) -> bool {
    req.params
        .as_ref()
        .is_some_and(|p| p.get("guided_version").is_some() || p.get("revision").is_some())
}

pub(super) fn unavailable(req: JsonRpcRequest) -> JsonRpcResponse {
    JsonRpcResponse::error(
        req.id,
        INVALID_PARAMS,
        "Native authorization request unavailable",
    )
}

fn params<T: serde::de::DeserializeOwned>(req: &JsonRpcRequest) -> Option<T> {
    let mut p = req.params.clone()?;
    if p.as_object_mut()?.remove("guided_version")?.as_u64()? != VERSION {
        return None;
    }
    serde_json::from_value(p).ok()
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revoke {
    id: Uuid,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    id: Uuid,
    revision: u64,
    uses: Option<u8>,
    ttl_seconds: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    id: Uuid,
    revision: u64,
    action: Action,
    device: Option<Uuid>,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Verify,
    Approve,
    Refuse,
    Cancel,
    Reapply,
    SelectDevice,
}

pub(super) async fn snapshot(
    req: &JsonRpcRequest,
    sessions: &dyn SessionStore,
    result: &mut Value,
) -> Option<()> {
    params::<Empty>(req)?;
    let origin = current_panel_shell_origin()?;
    origin.guided_actor()?;
    let cards: Vec<_> = LIVE.lock().unwrap().values().cloned().collect();
    let mut views = Vec::new();
    for weak in cards {
        let Some(card) = weak.upgrade() else {
            continue;
        };
        if let Some(pending) = result["pending"].as_array_mut() {
            pending.retain(|p| p["record"]["id"] != card.approval);
        }
        let Some((actor, view)) = card.project_view(&origin, sessions).await else {
            continue;
        };
        let i = card.coordinator.intent();
        let mut actions = vec!["cancel"];
        if view.can_decide {
            actions.extend(["approve", "refuse"]);
        }
        if view.can_decide && delegable(&i.key.resource, i.policy) {
            actions.push("delegate");
        }
        views.push(json!({"id":view.id,"session_key":i.session,"revision":view.revision,"status":format!("{:?}",view.status),"device":view.device,"ingress":format!("{:?}",view.ingress),"impact":view.impact,"remaining_ms":view.remaining_ms,"can_decide":view.can_decide,"requester":actor.user()==i.key.requester,"operator":actor.user()==i.operator,"actions":actions}));
    }
    let prompts: Vec<_> = CHOICES.lock().unwrap().values().cloned().collect();
    for weak in prompts {
        let Some(prompt) = weak.upgrade() else {
            continue;
        };
        if prompt.visible(&origin).is_none()
            || !native_session_visible(sessions, &prompt.session).await
        {
            continue;
        }
        let mut view = prompt.view.clone();
        view["id"] = json!(prompt.id);
        view["revision"] = json!(prompt.revision);
        view["session_key"] = json!(prompt.session);
        view["requester"] = json!(true);
        view["remaining_ms"] = json!(prompt
            .deadline
            .saturating_duration_since(std::time::Instant::now())
            .as_millis() as u64);
        views.push(view);
    }
    for (id, session, impact) in origin
        .guided_store()
        .cancelled_device_choices(&origin.guided_actor()?, None)
        .ok()?
    {
        if native_session_visible(sessions, &session).await {
            views.push(json!({"id":id,"session_key":session,"revision":1,"status":"Denied","device_choice":true,"impact":impact,"requester":true,"actions":["reapply"]}));
        }
    }
    for check in origin
        .guided_store()
        .guided_verifications(&origin.guided_actor()?)
        .ok()?
    {
        if native_session_visible(sessions, &check.session).await {
            views.push(json!({"id":check.id,"session_key":check.session,"revision":check.revision,"status":"Unknown","can_decide":false,"actions":["verify"]}));
        }
    }
    result["guided_version"] = json!(VERSION);
    result["guided"] = Value::Array(views);
    result["guidance"] =
        json!(crate::gateway::execution_engine::shell_native::guided_guidance(&origin));
    Some(())
}

fn live(id: Uuid) -> Option<Arc<Card>> {
    LIVE.lock().unwrap().get(&id)?.upgrade()
}
async fn execute(req: &JsonRpcRequest, sessions: &dyn SessionStore) -> Option<Value> {
    let origin = current_panel_shell_origin()?;
    match req.method.as_str() {
        "exec.native.delegations.list" => {
            params::<Empty>(req)?;
            let grants = origin
                .guided_store()
                .list_guided(&origin.guided_actor()?)
                .ok()?;
            let history = origin
                .guided_store()
                .guided_audit(&origin.guided_actor()?)
                .ok()?;
            Some(json!({"delegations":grants,"history":history}))
        }
        "exec.native.delegations.revoke" => {
            let p = params::<Revoke>(req)?;
            origin
                .guided_store()
                .revoke_guided(&origin.guided_actor()?, p.id)
                .ok()?;
            Some(json!({"ok":true}))
        }
        "exec.native.delegations.create" => {
            let p = params::<Create>(req)?;
            let card = live(p.id)?;
            let (actor, view) = card.project_view(&origin, sessions).await?;
            if !view.can_decide || view.revision != p.revision {
                return None;
            }
            let mut limits = Delegation::default();
            if let Some(n) = p.uses {
                limits.uses = n;
            }
            if let Some(n) = p.ttl_seconds {
                limits.ttl = Duration::from_secs(n);
            }
            let id = card
                .coordinator
                .issue_for_card(&actor, p.id, p.revision, limits)
                .ok()?;
            card.changed(Some(view.revision + 1));
            Some(json!({"id":id,"revision":view.revision+1}))
        }
        "exec.native.control" => {
            let p = params::<Control>(req)?;
            if p.device.is_some() != matches!(p.action, Action::SelectDevice) {
                return None;
            }
            let prompt = CHOICES.lock().ok()?.get(&p.id).and_then(Weak::upgrade);
            if let Some(prompt) = prompt {
                if p.revision != prompt.revision
                    || !native_session_visible(sessions, &prompt.session).await
                {
                    return None;
                }
                let actor = prompt.visible(&origin)?;
                let (ack, done) = tokio::sync::oneshot::channel();
                let answer = match p.action {
                    Action::Reapply if prompt.view["status"] == "Denied" => {
                        Answer::Reapply(actor, ack)
                    }
                    Action::SelectDevice
                        if prompt.view["status"] == "SelectDevice"
                            && prompt.view["actions"]
                                .as_array()?
                                .iter()
                                .any(|action| action == "select_device") =>
                    {
                        let id = p.device?;
                        if !prompt.view["devices"]
                            .as_array()?
                            .iter()
                            .any(|d| d["id"] == json!(id))
                        {
                            return None;
                        }
                        Answer::Device(id)
                    }
                    Action::Cancel if prompt.view["status"] == "SelectDevice" => {
                        Answer::Cancel(actor, ack)
                    }
                    _ => return None,
                };
                prompt.reply.lock().ok()?.take()?.send(answer).ok()?;
                drop(prompt);
                if matches!(p.action, Action::Reapply | Action::Cancel) {
                    done.await.ok()?;
                }
                return Some(json!({"ok":true,"revision":p.revision+1}));
            }
            if matches!(p.action, Action::Reapply) && p.revision == 1 {
                let actor = origin.guided_actor()?;
                let store = origin.guided_store();
                let (_, session, _) = store
                    .cancelled_device_choices(&actor, Some(p.id))
                    .ok()?
                    .into_iter()
                    .next()?;
                if !native_session_visible(sessions, &session).await {
                    return None;
                }
                store
                    .reapply_device_choice(p.id, &origin.guided_actor()?, &session)
                    .ok()?;
                crate::gateway::execution_engine::shell_native::guided_changed();
                return Some(json!({"ok":true,"revision":2}));
            }
            if matches!(p.action, Action::Verify) {
                let current = || {
                    origin
                        .guided_store()
                        .guided_verifications(&origin.guided_actor()?)
                        .ok()?
                        .into_iter()
                        .find(|item| item.id == p.id && item.revision == p.revision)
                };
                let check = current()?;
                if !native_session_visible(sessions, &check.session).await {
                    return None;
                }
                let verified = crate::gateway::execution_engine::shell_native::guided_verify_only(
                    &origin, &check,
                )
                .await?;
                if current()? != check || !native_session_visible(sessions, &check.session).await {
                    return None;
                }
                return Some(
                    json!({"revision":check.revision,"status":if verified {"Verified"} else {"Unknown"}}),
                );
            }
            let card = live(p.id)?;
            let (actor, view) = card.project_view(&origin, sessions).await?;
            if view.revision != p.revision {
                return None;
            }
            let choice = match p.action {
                Action::Verify | Action::SelectDevice | Action::Reapply => return None,
                Action::Cancel => Choice::Cancel,
                Action::Approve => Choice::Approve,
                Action::Refuse => Choice::Refuse,
            };
            if !view.can_decide && choice != Choice::Cancel {
                return None;
            }
            let updated = card
                .coordinator
                .decide(p.id, p.revision, &actor, choice)
                .ok()?;
            card.changed(Some(updated.revision));
            if choice == Choice::Cancel {
                card.cancel.cancel();
            } else if choice == Choice::Refuse {
                card.resolve(ApprovalDecisionType::Deny).ok()?;
            } else if card.coordinator.ready_for_release(p.id, false).ok()? {
                card.resolve(ApprovalDecisionType::AllowOnce).ok()?;
            }
            Some(json!({"ok":true,"revision":updated.revision}))
        }
        _ => None,
    }
}

pub(super) async fn handle(req: JsonRpcRequest, sessions: &dyn SessionStore) -> JsonRpcResponse {
    match execute(&req, sessions).await {
        Some(v) => JsonRpcResponse::success(req.id, v),
        None => unavailable(req),
    }
}
