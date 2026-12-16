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

fn bound_targets(
    origin: &crate::gateway::server::connection::dispatch::PanelShellOrigin,
    targets: Vec<NativeTarget>,
) -> Vec<(Value, NativeTarget, Binding)> {
    let candidates = unique_targets(targets);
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

pub(super) struct NativeOffer {
    source: crate::gateway::desktop_capability::NativePublication,
    targets: Vec<(Value, NativeTarget, Binding)>,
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
    let mut targets = bound_targets(&route.origin, host.targets(route.origin.user_id()));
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
    for (selector, _, _) in &targets {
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
    definition.description.push_str(" For a matching request, initiate the native action yourself. Use only one exact object below, with no command or input. The local operator handles consent. Never request or transmit passwords, tokens, keys or device codes. Only verified means complete. Never retry an unknown result. Available actions: ");
    for (entry, _, _) in targets {
        definition.description.push_str(&entry.to_string());
        definition.description.push(' ');
    }
}

pub(crate) async fn execute(
    service: &ScopedToolService,
    approval: &OperatorApprovalRequester,
    cancel: &CancellationToken,
    action: &Interaction,
) -> Result<Value, Denied> {
    let host = shell_host().ok_or(Denied::UnverifiedPolicy)?;
    let route = service.shell_route()?;
    let offer = route
        .native_offer
        .get()
        .filter(|offer| host.matches(&offer.source))
        .ok_or(Denied::UnverifiedPolicy)?;
    let (target, binding) = bound_targets(&route.origin, host.targets(route.origin.user_id()))
        .into_iter()
        .filter(|entry| offer.targets.contains(entry))
        .find_map(|(selector, t, binding)| {
            (Interaction::parse(selector).as_ref() == Ok(action)).then_some((t, binding))
        })
        .ok_or(Denied::UnverifiedPolicy)?;
    let auth = ShellAuthority::bind(service, Instant::now() + Duration::from_secs(180)).await?;
    let status = auth
        .authorize_native(service, &host, target, &binding, approval, cancel)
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

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_desktop::shell_auth::{HostBinding, TargetLabel};
    #[test]
    fn ambiguous_operators_never_publish_a_shared_selector() {
        let target = |operator| NativeTarget {
            binding: HostBinding::new("host", operator).unwrap(),
            operation: NativeRequest::Unlock {
                purpose: TargetLabel::new("purpose").unwrap(),
            },
        };
        assert!(unique_targets(vec![target("one"), target("two")]).is_empty());
        let targets = unique_targets(vec![target("one")]);
        assert_eq!(targets.len(), 1);
        assert_eq!(
            targets[0].0,
            json!({"native_action":"unlock","purpose":"purpose"})
        );
    }
}
