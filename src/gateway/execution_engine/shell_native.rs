//! The requester selects an operation already bound by the trusted host.
use super::shell_authority::ShellAuthority;
use crate::approval::operator_requester::OperatorApprovalRequester;
use crate::builtin_tools::bash_interaction::Interaction;
use crate::gateway::desktop_capability::shell_host;
use crate::gateway::security::store::{Binding, BindingKey, Purpose, ShellAccountGuard};
use crate::sandbox::shell_lifecycle::ShellEffectDenied as Denied;
use crate::tools::{service::ToolDefinition, ScopedToolService};
use aleph_desktop::shell_auth::{NativeRequest, NativeStatus, NativeTarget};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn selector(target: &NativeTarget) -> Value {
    match &target.operation {
        NativeRequest::Install(plan) => {
            json!({"native_action":"install","source":plan.source.as_str(),"package":plan.package.name.as_str(),"version":plan.package.version.as_str()})
        }
        NativeRequest::GitHubLogin { host, account, .. } => {
            json!({"native_action":"github_login","host":host.as_str(),"account":account.as_str()})
        }
        NativeRequest::SshConnect { host, account } => {
            json!({"native_action":"ssh_connect","host":host.as_str(),"account":account.as_str()})
        }
        NativeRequest::Unlock { purpose } => {
            json!({"native_action":"unlock","purpose":purpose.as_str()})
        }
    }
}

fn unique_targets(targets: Vec<NativeTarget>) -> Vec<(Value, NativeTarget)> {
    if targets.len() > 64 {
        return Vec::new();
    }
    let entries: Vec<_> = targets.into_iter().map(|t| (selector(&t), t)).collect();
    entries
        .iter()
        .filter(|(value, t)| {
            t.approval_summary().is_some()
                && Interaction::parse(value.clone()).is_ok()
                && entries.iter().filter(|(v, _)| v == value).count() == 1
        })
        .cloned()
        .collect()
}

fn resolve_binding(
    account: &ShellAccountGuard<'_>,
    requester: &str,
    target: &NativeTarget,
) -> Option<Binding> {
    let (installation, os_account) = target.binding.identity()?;
    let purpose = Purpose::for_target(target);
    let binding = account
        .operator_binding(&BindingKey {
            installation,
            requester: requester.to_owned(),
            purpose,
        })
        .ok()?;
    (binding.operator_id == target.binding.operator()
        && binding.os_account_incarnation == os_account)
        .then_some(binding)
}

fn offered_target(
    account: &ShellAccountGuard<'_>,
    requester: &str,
    ingress: crate::config::types::policies::PanelIngress,
    selector: Value,
    target: NativeTarget,
) -> Option<(Value, NativeTarget, Option<Binding>)> {
    let binding = resolve_binding(account, requester, &target);
    let local = matches!(
        ingress,
        crate::config::types::policies::PanelIngress::DesktopIpc
    );
    (local || binding.is_some()).then_some((selector, target, binding))
}

#[cfg(test)]
#[test]
fn guided_gateway_requires_registered_host_and_matching_operator_account() {
    use crate::config::types::policies::PanelIngress::{DesktopIpc, GatewayPanel};
    use crate::gateway::security::store::{
        guided::tests::{fixture, install_target},
        UserRole,
    };
    let (_dir, store) = fixture();
    let guard = store
        .try_shell_account_guard("alice", "alice", "alice", UserRole::Admin)
        .unwrap()
        .unwrap();
    let offer = |ingress, requester: &str, change| {
        let target = install_target(change);
        offered_target(&guard, requester, ingress, selector(&target), target)
    };
    assert!(offer(GatewayPanel, "alice", "").unwrap().2.is_some());
    assert!(offer(GatewayPanel, "other", "").is_none());
    assert!(offer(GatewayPanel, "alice", "device").is_none());
    assert!(offer(GatewayPanel, "alice", "account").is_none());
    assert!(offer(DesktopIpc, "alice", "device").unwrap().2.is_none());
}

pub(crate) fn guided_guidance(
    origin: &crate::gateway::server::connection::dispatch::PanelShellOrigin,
) -> &'static str {
    let Some(host) = shell_host() else {
        return "unavailable";
    };
    let candidates = device_candidates(host.targets(origin.user_id()));
    if candidates.is_empty() {
        return "unavailable";
    }
    if !bound_targets(origin, candidates).is_empty() {
        return "ready";
    }
    match origin.ingress() {
        crate::config::types::policies::PanelIngress::DesktopIpc => "connect_device",
        crate::config::types::policies::PanelIngress::GatewayPanel => "select_device",
    }
}

/// An explicit readback never creates an approval, release handle, or resume event.
pub(crate) async fn guided_verify_only(
    origin: &crate::gateway::server::connection::dispatch::PanelShellOrigin,
    check: &crate::gateway::security::store::guided::Verification,
) -> Option<bool> {
    let host = shell_host()?;
    let current = || {
        bound_targets(origin, device_candidates(host.targets(origin.user_id())))
            .into_iter()
            .find(|(_, target, binding)| {
                binding.generation == check.generation
                    && target_digest(target) == Some(check.target)
            })
    };
    let (_, target, _) = current()?;
    let verified = tokio::time::timeout(
        Duration::from_secs(180),
        host.verify_only(&target, origin.user_id()),
    )
    .await
    .ok()?;
    let (_, now, _) = current()?;
    (target == now).then_some(verified)
}

fn bound_targets(
    origin: &crate::gateway::server::connection::dispatch::PanelShellOrigin,
    candidates: Vec<(Value, NativeTarget)>,
) -> Vec<(Value, NativeTarget, Binding)> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let Ok(guard) = origin.try_effect_guard() else {
        return Vec::new();
    };
    candidates
        .into_iter()
        .filter_map(|(value, target)| {
            let binding = resolve_binding(guard.account(), origin.user_id(), &target)?;
            Some((value, target, binding))
        })
        .collect()
}

// Ambiguity is resolved by the requester, never by provider order or a model field.
fn device_candidates(targets: Vec<NativeTarget>) -> Vec<(Value, NativeTarget)> {
    if targets.len() > 64 {
        return vec![];
    }
    targets
        .iter()
        .filter_map(|target| {
            let (installation, _) = target.binding.identity()?;
            let value = selector(target);
            target.approval_summary()?;
            Interaction::parse(value.clone()).ok()?;
            let count = targets
                .iter()
                .filter(|other| {
                    other
                        .binding
                        .identity()
                        .is_some_and(|(id, _)| id == installation)
                        && selector(other) == value
                })
                .count();
            (count == 1).then(|| (value, target.clone()))
        })
        .collect()
}

type OfferedTarget = (Value, NativeTarget, Option<Binding>);

pub(super) struct NativeOffer {
    source: crate::gateway::desktop_capability::NativePublication,
    targets: Vec<OfferedTarget>,
}

fn advertise_selector(fields: &mut serde_json::Map<String, Value>, selector: &Value) {
    for (key, v) in selector.as_object().expect("typed selector") {
        let property = fields
            .entry(key.clone())
            .or_insert_with(|| json!({"type":"string","enum":[]}));
        if let Some(options) = property["enum"].as_array_mut() {
            if !options.contains(v) {
                options.push(v.clone());
            }
        }
    }
}

pub(crate) fn advertise(service: &ScopedToolService, definition: &mut ToolDefinition) {
    let Ok(route) = service.shell_route() else {
        return;
    };
    if service.capture_paired_shell().is_err() {
        return;
    }
    let Some(host) = shell_host() else {
        definition.description.push_str(" Native consent is unavailable on this execution host. Never ask for credentials or delegate privileged commands to the user. Continue independent work and report which native action requires a trusted desktop connection.");
        return;
    };
    let candidates = device_candidates(host.targets(route.origin.user_id()));
    let Ok(guard) = route.origin.try_effect_guard() else {
        return;
    };
    let mut targets: Vec<_> = candidates
        .into_iter()
        .filter_map(|(s, t)| {
            offered_target(
                guard.account(),
                route.origin.user_id(),
                route.origin.ingress(),
                s,
                t,
            )
        })
        .collect();
    drop(guard);
    if !targets
        .iter()
        .any(|(_, target, _)| matches!(target.operation, NativeRequest::SshConnect { .. }))
    {
        definition.description.push_str(" For SSH checks, use only an enrolled target with a host record verified by the installation owner. If unavailable, request trusted provisioning or select another enrolled device. Never accept an unknown host key.");
    }
    if targets.is_empty() {
        definition.description.push_str(" No native target is bound. Enrollment is local to the execution host, in the desktop Shell Authority menu when available. Never request secrets, run a substitute privileged command, or invent an action. Continue independent work while waiting for enrollment.");
        return;
    }
    let Some(fields) = definition
        .input_schema
        .get_mut("properties")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    let offer = route.native_offer.get_or_init(|| NativeOffer {
        source: host.publication(),
        targets: targets.clone(),
    });
    if !host.matches(&offer.source) {
        return;
    }
    targets.retain(|entry| offer.targets.contains(entry));
    if targets.is_empty() {
        return;
    }
    let mut selectors = Vec::new();
    for (selector, _, _) in &targets {
        if !selectors.contains(&selector) {
            selectors.push(selector);
            advertise_selector(fields, selector);
        }
    }
    definition.description.push_str(" For a matching request, initiate the native action yourself. Use only one exact object below, with no command or input. Wait for the trusted device to confirm consent. Never request or transmit passwords, tokens, keys or device codes. Only verified means complete. Never retry an unknown result. Available actions: ");
    for entry in selectors {
        definition.description.push_str(&entry.to_string());
        definition.description.push(' ');
    }
}

fn current_offer(
    service: &ScopedToolService,
) -> Result<(ReadyShellHost, &PairedShellRoute, &NativeOffer), Denied> {
    let host = shell_host().ok_or(Denied::UnverifiedPolicy)?;
    let route = service.shell_route()?;
    let offer = route
        .native_offer
        .get()
        .filter(|offer| host.matches(&offer.source))
        .ok_or(Denied::UnverifiedPolicy)?;
    Ok((host, route, offer))
}

impl NativeOffer {
    fn candidates(&self, action: &Interaction) -> Result<Vec<&OfferedTarget>, Denied> {
        let candidates: Vec<_> = self
            .targets
            .iter()
            .filter(|(s, _, _)| Interaction::parse(s.clone()).as_ref() == Ok(action))
            .collect();
        if candidates.is_empty() {
            return Err(Denied::UnverifiedPolicy);
        }
        Ok(candidates)
    }
}

pub(crate) fn validate(service: &ScopedToolService, action: &Interaction) -> Result<(), Denied> {
    // Never retain a ready host or an offer across journal entry.
    let (_host, _, offer) = current_offer(service)?;
    offer.candidates(action).map(drop)
}

pub(crate) async fn execute(
    service: &ScopedToolService,
    approval: &OperatorApprovalRequester,
    cancel: &CancellationToken,
    action: &Interaction,
) -> Result<Value, Denied> {
    let (host, route, offer) = current_offer(service)?;
    let deadline = Instant::now() + Duration::from_secs(180);
    let candidates = offer.candidates(action)?;
    let (target, binding) = match candidates.as_slice() {
        [(_, target, Some(binding))] => (target.clone(), binding.clone()),
        _ => select_device(route, approval, cancel, deadline, offer, &candidates).await?,
    };
    if !device_candidates(host.targets(route.origin.user_id()))
        .iter()
        .any(|(_, t)| t == &target)
    {
        return Err(Denied::Stale);
    }
    let auth = ShellAuthority::bind(service, deadline).await?;
    let status = auth
        .authorize_native(service, &host, target, &binding, approval, cancel, None)
        .await?;
    Ok(match status {
        NativeStatus::Unknown => {
            json!({"status":"outcome_unknown","next_action":"verify_before_retry"})
        }
        NativeStatus::NeedsOperator => {
            json!({"status":"needs_operator","next_action":"reconnect_trusted_desktop"})
        }
        _ => json!({"status":status.as_str()}),
    })
}

fn native_resource(target: &NativeTarget) -> Resource {
    match &target.operation {
        NativeRequest::Install(plan) => Resource::Install(plan.package.name.as_str().into()),
        NativeRequest::GitHubLogin { host, account, .. } => Resource::Login {
            service: host.as_str().into(),
            account: account.as_str().to_ascii_lowercase(),
        },
        NativeRequest::SshConnect { host, account } => Resource::Ssh {
            host: host.as_str().into(),
            account: account.as_str().into(),
        },
        NativeRequest::Unlock { purpose } => Resource::Unlock(purpose.as_str().into()),
    }
}

struct PendingDeviceChoice(&'static SecurityStore, uuid::Uuid);
impl Drop for PendingDeviceChoice {
    fn drop(&mut self) {
        if self.0.close_device_choice(self.1).is_err() {
            tracing::warn!("Could not retire pending device choice before expiry");
        }
    }
}

async fn select_device(
    route: &PairedShellRoute,
    approval: &OperatorApprovalRequester,
    cancel: &CancellationToken,
    deadline: Instant,
    offer: &NativeOffer,
    candidates: &[&OfferedTarget],
) -> Result<(NativeTarget, Binding), Denied> {
    let UsersAuthority::Durable(store) = users_authority() else {
        return Err(Denied::Stale);
    };
    if !std::ptr::eq(store, route.origin.guided_store()) {
        return Err(Denied::Stale);
    }
    let requester = route.origin.user_id();
    let (_, first, _) = *candidates.first().ok_or(Denied::Stale)?;
    let resource = native_resource(first);
    if candidates
        .iter()
        .any(|(_, target, _)| native_resource(target) != resource)
    {
        return Err(Denied::Stale);
    }
    let impact = match &resource {
        Resource::Install(name) => format!("Install {name}"),
        Resource::Login { service, account } => format!("Sign in to {service} as {account}"),
        Resource::Ssh { host, account } => format!("SSH {account}@{host}"),
        Resource::Unlock(purpose) => format!("Unlock {purpose}"),
        _ => return Err(Denied::Stale),
    };
    let session = route.session.to_key_string();
    let mut changes = subscribe_guided();
    let mut selected = None;
    loop {
        if cancel.is_cancelled() || Instant::now() >= deadline {
            return Err(Denied::Stale);
        }
        let host = shell_host()
            .filter(|h| h.matches(&offer.source))
            .ok_or(Denied::Stale)?;
        let current = device_candidates(host.targets(requester));
        let mut devices = Vec::new();
        let mut choices = Vec::new();
        {
            let guard = route.origin.try_effect_guard().map_err(|_| Denied::Stale)?;
            for (_, target, previous) in candidates.iter().copied() {
                if !current.iter().any(|(_, t)| t == target) {
                    continue;
                }
                let binding = resolve_binding(guard.account(), requester, target);
                if previous.is_some() && *previous != binding {
                    continue;
                }
                if selected.as_ref() == Some(target) {
                    if let Some(binding) = binding {
                        return Ok((target.clone(), binding));
                    }
                } else if selected.is_some() {
                    continue;
                }
                let id = uuid::Uuid::new_v4();
                let (device, _) = target.binding.identity().ok_or(Denied::Stale)?;
                devices.push(json!({"id":id,"device":device,"impact":target.approval_summary(),"enrolled":binding.is_some()}));
                choices.push((id, target));
            }
        }
        if choices.is_empty() {
            return Err(Denied::Stale);
        }
        let actions = if selected.is_some() {
            vec!["cancel"]
        } else {
            vec!["select_device", "cancel"]
        };
        let view = json!({
            "status": "SelectDevice", "devices": devices, "actions": actions,
            "ingress": format!("{:?}", route.origin.ingress()),
        });
        let id = uuid::Uuid::new_v4();
        let until = current_timestamp_ms()
            + deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as i64;
        store
            .begin_device_choice(
                id,
                &route.run_id,
                requester,
                &resource,
                &session,
                &impact,
                until,
            )
            .map_err(|_| Denied::ApprovalRequired)?;
        let pending = PendingDeviceChoice(store, id);
        let (prompt, reply) = Prompt {
            id,
            revision: 0,
            requester: requester.to_owned(),
            session: session.clone(),
            store,
            bus: approval.guided_bus(),
            deadline,
            reply: Mutex::new(None),
            view,
        }
        .publish();
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Denied::Stale),
            _ = tokio::time::sleep_until(deadline.into()) => return Err(Denied::Stale),
            result = reply => match result {
                Ok(Answer::Cancel(actor, ack)) => {
                    store.cancel_device_choice(id, &actor).map_err(|_| Denied::Stale)?;
                    drop(prompt);
                    drop(pending);
                    let _ = ack.send(());
                    // A live request can resume selection only after the requester explicitly reapplies.
                    while store.device_choice_cancelled(id).map_err(|_| Denied::Stale)? {
                        tokio::select! {
                            _ = cancel.cancelled() => return Err(Denied::Stale),
                            _ = tokio::time::sleep_until(deadline.into()) => return Err(Denied::ApprovalRequired),
                            _ = changes.changed() => {},
                        }
                    }
                    selected = None;
                    continue;
                }
                Ok(Answer::Device(id)) if selected.is_none() => {
                    let (_, target) = choices.into_iter().find(|(key, _)| *key == id).ok_or(Denied::Stale)?;
                    selected = Some(target.clone());
                }
                _ => return Err(Denied::ApprovalRequired),
            },
            _ = changes.changed() => {},
        }
        drop(prompt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_desktop::shell_auth::{HostBinding, TargetLabel};
    #[test]
    fn guided_terminal_prompt_cannot_select_a_native_target() {
        let prompt = r#"{"native_action":"unlock","purpose":"vault"}"#;
        assert!(Interaction::parse(json!({"output": prompt})).is_err());
        assert!(Interaction::parse(
            json!({"native_action":"unlock", "purpose":"vault", "output": prompt})
        )
        .is_err());
    }

    #[test]
    fn ambiguous_operators_never_publish_a_shared_selector() {
        let target = |operator| NativeTarget {
            binding: HostBinding::new("host", operator).unwrap(),
            operation: NativeRequest::Unlock {
                purpose: TargetLabel::new("purpose").unwrap(),
            },
        };
        assert!(unique_targets(vec![target("one"), target("two")]).is_empty());
        let identified = |n| {
            let mut t = target("operator");
            t.binding = t.binding.with_identity([n; 32], "account").unwrap();
            t
        };
        assert!(device_candidates(vec![identified(1), identified(1)]).is_empty());
        assert_eq!(
            device_candidates(vec![identified(1), identified(2)]).len(),
            2
        );
        let targets = unique_targets(vec![target("one")]);
        assert_eq!(targets.len(), 1);
        assert_eq!(
            targets[0].0,
            json!({"native_action":"unlock","purpose":"purpose"})
        );
    }
}

use super::shell_authority::{PairedShellRoute, VerifiedOrigin};
use crate::approval::guided::{
    coordinator::{AttemptId, Coordinator},
    AuthorizationIntent, Consent, Event, Observation, Policy, RefusalKey, Resource,
    SubmissionPhase,
};
use crate::gateway::desktop_capability::ReadyShellHost;
use crate::gateway::security::store::{
    current_timestamp_ms,
    slot::{users_authority, UsersAuthority},
    SecurityStore,
};

fn target_digest(target: &NativeTarget) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    let (device, account) = target.binding.identity()?;
    Some(
        Sha256::digest(
            serde_json::to_vec(&(
                device,
                account,
                target.binding.operator(),
                target.approval_summary()?,
            ))
            .ok()?,
        )
        .into(),
    )
}

use crate::gateway::event_bus::GatewayEventBus;
use crate::gateway::handlers::exec_approvals::guided::{notify, Answer, Prompt};
use std::sync::{Arc, Mutex};

pub(super) struct NativeProgress {
    bus: Arc<GatewayEventBus>,
    pub id: AttemptId,
    store: &'static SecurityStore,
    pub(super) coordinator: std::sync::Arc<Coordinator<'static>>,
    cancellation: CancellationToken,
    coordinated: bool,
    settled: std::sync::atomic::AtomicBool,
}

fn native_coordinator(
    store: &'static SecurityStore,
    route: &PairedShellRoute,
    host: &ReadyShellHost,
    binding: &Binding,
    target: &NativeTarget,
    call: &crate::approval::CallIdentity,
    wait: Option<&OnlineWait>,
) -> Result<Coordinator<'static>, Denied> {
    let resource = native_resource(target);
    let requester = route.origin.user_id().to_owned();
    let intent = AuthorizationIntent {
        id: wait
            .map(|w| w.intent.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        tenant: format!("personal:{requester}"),
        session: route.session.to_key_string(),
        step: wait.map_or(&call.call_id, |w| &w.step).clone(),
        call: call.call_id.clone(),
        tool: "bash".into(),
        ingress: route.origin.ingress(),
        operator: binding.operator_id.clone(),
        purpose: "native".into(),
        scope: "single_call".into(),
        target_digest: target_digest(target).ok_or(Denied::Stale)?,
        key: RefusalKey {
            root: wait.map_or(&route.run_id, |w| &w.root).clone(),
            requester,
            device: binding.key.installation,
            resource,
        },
        refused_key: None,
        policy: Policy::RequireConsent,
        available: true,
        requester_choice: Consent::Pending,
        operator_choice: Consent::Pending,
    };
    let coordinator = Coordinator::new(
        store,
        intent,
        target.clone(),
        call.clone(),
        binding.generation,
        host.publication().generation,
    );
    Ok(coordinator)
}

pub(super) async fn track_native(
    bus: Arc<GatewayEventBus>,
    route: &PairedShellRoute,
    host: &ReadyShellHost,
    binding: &Binding,
    target: &NativeTarget,
    call: &crate::approval::CallIdentity,
    origin: &VerifiedOrigin,
    deadline: Instant,
    cancellation: &CancellationToken,
    wait: Option<&OnlineWait>,
) -> Result<Option<NativeProgress>, Denied> {
    let store = match users_authority() {
        UsersAuthority::Durable(store) => store,
        UsersAuthority::Absent if wait.is_some() => return Err(Denied::Stale),
        UsersAuthority::Absent => return Ok(None),
        UsersAuthority::Degraded { .. } => return Err(Denied::Stale),
    };
    if wait.is_some_and(|w| w.verification.is_some()) {
        return Err(Denied::Stale);
    }
    let coordinator = native_coordinator(store, route, host, binding, target, call, wait)?;
    let tasks = store.guided_store().await.map_err(|_| Denied::Stale)?;
    let until = current_timestamp_ms()
        + deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as i64;
    let id = if let Some(wait) = wait {
        tasks
            .begin_and_claim_online(store, wait, || match wait.interrupted {
                Some(previous) => coordinator.resume_interrupted(origin, until, previous),
                None => coordinator.begin(origin, Some(until), &[]),
            })
            .await
            .map_err(|_| Denied::Stale)?
    } else {
        let id = coordinator
            .begin(origin, Some(until), &[])
            .map_err(|_| Denied::Stale)?;
        if tasks.wait_guided(store, id, None).await.is_err() {
            let _ = store.record_guided_event(id, Event::Disconnected);
            return Err(Denied::Stale);
        }
        id
    };
    Ok(Some(NativeProgress {
        bus,
        id,
        store,
        coordinator: std::sync::Arc::new(coordinator),
        cancellation: cancellation.child_token(),
        coordinated: wait.is_some_and(|w| w.coordinated),
        settled: false.into(),
    }))
}

impl Drop for NativeProgress {
    fn drop(&mut self) {
        if !self.settled.load(std::sync::atomic::Ordering::Relaxed)
            && self.stop(false, false).is_err()
        {
            tracing::warn!("Native progress could not be closed; retained for reconciliation");
        }
        // The approval card is already gone. Invalidate again after the durable outcome.
        if let Ok(event) = self.store.guided_identity(self.id) {
            notify(
                &self.bus,
                &event.requester,
                &event.session,
                self.id,
                Some(event.revision),
            );
        }
    }
}

impl NativeProgress {
    pub(super) async fn reapply(
        &mut self,
        authority: &ShellAuthority,
        service: &ScopedToolService,
        binding: &Binding,
        deadline: Instant,
    ) -> Result<(), Denied> {
        let view = self
            .coordinator
            .refused_card(self.id)
            .map_err(|_| Denied::ApprovalRequired)?;
        let i = self.coordinator.intent();
        let deadline = deadline.min(Instant::now() + Duration::from_millis(view.remaining_ms));
        let (prompt, reply) = Prompt {
            id: self.id,
            revision: view.revision,
            requester: i.key.requester.clone(),
            session: i.session.clone(),
            store: self.store,
            bus: self.bus.clone(),
            deadline,
            reply: Mutex::new(None),
            view: json!({
                "status": "Denied", "device": view.device, "impact": view.impact,
                "operator": i.operator == i.key.requester, "ingress": format!("{:?}", i.ingress),
                "actions": ["reapply"],
            }),
        }
        .publish();
        let Ok(Answer::Reapply(actor, ack)) = (tokio::select! {
            reply=reply=>reply,
            _=self.cancellation.cancelled()=>return Err(Denied::Stale),
            _=tokio::time::sleep_until(deadline.into())=>return Err(Denied::ApprovalRequired),
        }) else {
            return Err(Denied::Stale);
        };
        drop(prompt);
        let origin = authority
            .check_native_origin(service, binding, &self.cancellation)
            .await?;
        let tasks = self.store.guided_store().await.map_err(|_| Denied::Stale)?;
        let (next, id) = tasks
            .reapply_guided(self.store, self.id, || {
                let until = current_timestamp_ms()
                    + deadline
                        .saturating_duration_since(Instant::now())
                        .as_millis() as i64;
                self.coordinator
                    .reapply_from_card(self.id, &actor, &origin, Some(until))
            })
            .await
            .map_err(|_| Denied::Stale)?;
        self.id = id;
        self.coordinator = Arc::new(next);
        self.settled
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let _ = ack.send(());
        Ok(())
    }

    pub(super) fn handoff_cancel(&self) -> CancellationToken {
        self.cancellation.clone()
    }

    pub(super) async fn pending_submission(
        &self,
    ) -> Result<tokio::sync::OwnedMutexGuard<rusqlite::Connection>, Denied> {
        self.store
            .guided_store()
            .await
            .map_err(|_| Denied::Stale)?
            .pending_submission(self.id)
            .await
            .map_err(|_| Denied::Stale)
    }
    pub(super) fn submitted(&self, account: &ShellAccountGuard<'_>) -> Result<(), Denied> {
        self.coordinator
            .record_approved_submission(self.id, account)
            .map_err(|_| Denied::Stale)
    }
    pub(super) fn verified_preflight(&self, account: &ShellAccountGuard<'_>) -> Result<(), Denied> {
        self.coordinator
            .record_verified_preflight(self.id, account)
            .map_err(|_| Denied::Stale)?;
        self.settled
            .store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
    pub(super) fn stop(&self, refused: bool, cancelled: bool) -> Result<(), Denied> {
        let event = if refused {
            Event::Refused(Observation::NotExecuted)
        } else if cancelled || self.cancellation.is_cancelled() {
            Event::Cancel
        } else {
            Event::Disconnected
        };
        self.store
            .record_guided_event(self.id, event)
            .map_err(|_| Denied::Stale)?;
        self.settled
            .store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
    pub(super) async fn finish(self, status: NativeStatus, cancelled: bool) -> Result<(), Denied> {
        if cancelled || status != NativeStatus::Verified {
            return self.stop(false, cancelled);
        }
        self.store
            .record_observation(self.id, Observation::Verified)
            .map_err(|_| Denied::Stale)?;
        self.settled
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.deliver_verified().await
    }
    pub(super) async fn deliver_verified(self) -> Result<(), Denied> {
        let tasks = self.store.guided_store().await.map_err(|_| Denied::Stale)?;
        tasks
            .deliver_guided(self.store)
            .await
            .map_err(|_| Denied::Stale)?;
        if !tasks
            .guided_ready(self.store, self.id, self.coordinated)
            .await
            .map_err(|_| Denied::Stale)?
        {
            return Err(Denied::Stale);
        }
        Ok(())
    }
}

// The normal resume coordinator still owns session admission, permission
// ceilings, the interrupted run marker and the one-shot retrigger.
#[derive(PartialEq, Eq)]
pub(crate) enum NativeResume {
    Ordinary,
    Hold,
    Verified(Vec<String>),
}

pub(crate) async fn native_resume(
    sessions: &dyn crate::gateway::session_store::SessionStore,
    session: &crate::session::service::SessionId,
    run: &str,
) -> NativeResume {
    use NativeResume::*;
    let store = match users_authority() {
        UsersAuthority::Durable(store) => store,
        UsersAuthority::Absent => return Ordinary,
        UsersAuthority::Degraded { .. } => return Hold,
    };
    let Ok(steps) = store.recovery_steps(&session.to_key_string(), run) else {
        return Hold;
    };
    if steps.is_empty() {
        return Ordinary;
    }
    let Ok(Some(meta)) = sessions.get_metadata(session).await else {
        return Hold;
    };
    let owner = crate::gateway::visibility::effective_owner(&meta);
    let Ok(tasks) = store.guided_store().await else {
        return Hold;
    };
    let mut calls = Vec::new();
    for step in steps {
        let id = step.event.attempt;
        if owner != step.event.requester || step.phase == SubmissionPhase::NotSubmitted {
            return Hold;
        }
        if step.phase == SubmissionPhase::SubmissionRecorded {
            let Some(host) = shell_host() else {
                return Hold;
            };
            let Some((_, target)) = device_candidates(host.targets(owner))
                .into_iter()
                .find(|(_, t)| target_digest(t) == Some(step.target))
            else {
                return Hold;
            };
            let Some((installation, account)) = target.binding.identity() else {
                return Hold;
            };
            let valid = || {
                store.guided_binding_current(
                    &BindingKey {
                        installation,
                        requester: owner.to_owned(),
                        purpose: Purpose::for_target(&target),
                    },
                    step.generation,
                    target.binding.operator(),
                    account,
                )
            };
            if !valid()
                || !matches!(
                    tokio::time::timeout(
                        Duration::from_secs(180),
                        host.verify_only(&target, owner)
                    )
                    .await,
                    Ok(true)
                )
                || !valid()
                || store.record_observation(id, Observation::Verified).is_err()
            {
                return Hold;
            }
        }
        if tasks.deliver_guided(store).await.is_err()
            || !matches!(tasks.chat_ready(store, id).await, Ok(true))
        {
            return Hold;
        }
        calls.push(step.event.step);
    }
    calls.sort();
    Verified(calls)
}

use crate::tasks::coordination::store::guided::OnlineWait;
use tokio::sync::watch;

static GUIDED_CHANGES: std::sync::LazyLock<watch::Sender<()>> =
    std::sync::LazyLock::new(|| watch::channel(()).0);

pub(crate) fn guided_changed() {
    GUIDED_CHANGES.send_replace(());
}
pub(super) fn subscribe_guided() -> watch::Receiver<()> {
    GUIDED_CHANGES.subscribe()
}

// A dispatch can request help with one published selector. It has no route,
// account guard, approval handle or way to invoke the host.
pub(crate) struct GuidedChild {
    child: String,
    turn: String,
    selectors: Vec<(Value, [u8; 32])>,
}
impl GuidedChild {
    pub(crate) async fn discover(child: String, turn: String) -> Option<Self> {
        let UsersAuthority::Durable(store) = users_authority() else {
            return None;
        };
        let tasks = store.guided_store().await.ok()?;
        let requester = tasks.child_requester(&child, &turn).await.ok()?;
        let selectors = unique_targets(shell_host()?.targets(&requester))
            .into_iter()
            .filter_map(|(s, t)| Some((s, target_digest(&t)?)))
            .collect::<Vec<_>>();
        (!selectors.is_empty()).then_some(Self {
            child,
            turn,
            selectors,
        })
    }
    pub(crate) fn advertise(&self, definition: &mut ToolDefinition) {
        definition.description.push_str(" Request help from the paired parent for one exact native action. This pauses the step and does not execute the action. Use only these objects:");
        for (s, _) in &self.selectors {
            definition.description.push(' ');
            definition.description.push_str(&s.to_string());
            if let Some(fields) = definition
                .input_schema
                .get_mut("properties")
                .and_then(Value::as_object_mut)
            {
                advertise_selector(fields, s);
            }
        }
    }
    pub(crate) async fn request(&self, input: &Value) -> Result<(), Denied> {
        let UsersAuthority::Durable(store) = users_authority() else {
            return Err(Denied::Stale);
        };
        let (_, target) = self
            .selectors
            .iter()
            .find(|(s, _)| s == input)
            .ok_or(Denied::UnverifiedPolicy)?;
        let tasks = store.guided_store().await.map_err(|_| Denied::Stale)?;
        tasks
            .request_guided_child(&self.child, &self.turn, *target)
            .await
            .map_err(|_| Denied::Stale)?;
        guided_changed();
        Ok(())
    }
}

pub(super) async fn wake_online(service: &ScopedToolService, cancel: &CancellationToken) {
    let (Ok(route), Some(approval)) = (service.shell_route(), service.native_approval()) else {
        return;
    };
    if cancel.is_cancelled() || service.capture_paired_shell().is_err() {
        return;
    }
    let UsersAuthority::Durable(store) = users_authority() else {
        return;
    };
    let Ok(tasks) = store.guided_store().await else {
        return;
    };
    let owner = route.origin.user_id();
    let Ok(waits) = tasks
        .online_waits(store, owner, &route.session.to_key_string())
        .await
    else {
        return;
    };
    for wait in waits {
        if cancel.is_cancelled() {
            return;
        }
        let Some(host) = shell_host() else { return };
        let Some((_, target, binding)) =
            bound_targets(&route.origin, device_candidates(host.targets(owner)))
                .into_iter()
                .find(|(_, t, _)| target_digest(t) == Some(wait.target))
        else {
            continue;
        };
        let remaining = wait
            .until
            .saturating_sub(current_timestamp_ms())
            .clamp(0, 180_000);
        if remaining == 0 {
            continue;
        }
        let Ok(auth) = ShellAuthority::bind(
            service,
            Instant::now() + Duration::from_millis(remaining as u64),
        )
        .await
        else {
            continue;
        };
        let call = crate::approval::CallIdentity {
            turn_id: uuid::Uuid::new_v4(),
            call_id: wait.call.clone(),
        };
        if let Some(id) = wait.verification {
            let Ok(coordinator) =
                native_coordinator(store, route, &host, &binding, &target, &call, Some(&wait))
            else {
                continue;
            };
            let current = || async {
                let Ok(origin) = auth.check_native_origin(service, &binding, cancel).await else {
                    return false;
                };
                matches!(coordinator.matches_submission(&origin, id), Ok(true))
                    && matches!(
                        tasks.verification_current(store, id, wait.target).await,
                        Ok(true)
                    )
            };
            if current().await
                && matches!(
                    tokio::time::timeout(
                        Duration::from_millis(remaining as u64),
                        host.verify_only(&target, owner)
                    )
                    .await,
                    Ok(true)
                )
                && current().await
                && store.record_observation(id, Observation::Verified).is_ok()
            {
                if let Err(error) = tasks.deliver_guided(store).await {
                    tracing::warn!(?error, "Could not deliver verified task");
                }
            }
            continue;
        }
        let result = crate::approval::tool_call::with_call_identity(
            Some(call),
            auth.authorize_native(
                service,
                &host,
                target,
                &binding,
                approval,
                cancel,
                Some(&wait),
            ),
        )
        .await;
        match result {
            Ok(NativeStatus::Verified) if !wait.coordinated => {
                if let Some(coordinator) =
                    crate::gateway::resume_coordinator::global_resume_coordinator()
                {
                    coordinator
                        .answer_online_native(&route.session, &wait.root)
                        .await;
                }
            }
            Err(reason) => tracing::debug!(?reason, "Guided continuation did not complete"),
            _ => {}
        }
    }
}
