//! Signed local host adapter for a fixed OS keyring consumer.
use super::*;
use crate::secrets::shell_access::{valid_keyring_account, CredentialSource};
use aleph_desktop::shell_auth::{FixedKeyApproval, FixedKeyConsumer, NativeStatus, TargetLabel};
use tokio::runtime::Handle;

struct KeyringGet {
    config: Arc<RwLock<Config>>,
    purpose: TargetLabel,
    policy: CredentialTarget,
    url: Url,
}

fn eligible(name: &str, policy: &CredentialTarget) -> Option<(TargetLabel, Url)> {
    let CredentialSource::Keyring { account } = &policy.source else {
        return None;
    };
    if !target_identifier(name) || !valid_keyring_account(account) {
        return None;
    }
    Some((TargetLabel::new(name)?, checked_target(policy).ok()?))
}

/// Freeze the exact approved configuration. Reconfiguration retires the old
/// target and requires rediscovery before the changed consumer can be used.
pub async fn fixed_key_consumers(config: Arc<RwLock<Config>>) -> Vec<Arc<dyn FixedKeyConsumer>> {
    let snapshot = config.read().await;
    snapshot
        .shell_access
        .targets
        .iter()
        .filter_map(|(name, policy)| {
            let (purpose, url) = eligible(name, policy)?;
            Some(Arc::new(KeyringGet {
                config: config.clone(),
                purpose,
                policy: policy.clone(),
                url,
            }) as Arc<dyn FixedKeyConsumer>)
        })
        .collect()
}

impl FixedKeyConsumer for KeyringGet {
    fn purpose(&self) -> &TargetLabel {
        &self.purpose
    }
    fn current(&self) -> bool {
        self.config.try_read().is_ok_and(|config| {
            config.shell_access.targets.get(self.purpose.as_str()) == Some(&self.policy)
        })
    }
    fn approve_once(
        &self,
        cancel: &CancellationToken,
        deadline: std::time::Instant,
    ) -> std::result::Result<(), NativeStatus> {
        let requester = operator_approval_requester().ok_or(NativeStatus::Unavailable)?;
        let action = single_use_action(format!(
            "Use credential target {} once: GET {}",
            self.purpose.as_str(),
            self.url
        ));
        let deadline = Instant::from_std(deadline).min(Instant::now() + APPROVAL_WINDOW);
        let runtime = Handle::try_current().map_err(|_| NativeStatus::Unavailable)?;
        let (decision, refused) = runtime.block_on(async {
            let pending = requester
                .begin_operator_once(&action, cancel.clone(), deadline, || {
                    self.current().then_some(())
                })
                .map_err(|_| NativeStatus::Unavailable)?;
            Ok::<_, NativeStatus>(pending.wait_with_refusal().await)
        })?;
        if refused {
            return Err(NativeStatus::Denied);
        }
        if decision.outcome != ApprovalOutcome::Approved
            || cancel.is_cancelled()
            || Instant::now() >= deadline
            || !self.current()
        {
            return Err(NativeStatus::Unavailable);
        }
        Ok(())
    }
    fn send(
        &self,
        approval: FixedKeyApproval,
        deadline: std::time::Instant,
        current: &dyn Fn() -> bool,
    ) -> Option<Box<dyn FnOnce() -> bool>> {
        if !approval.permits(&self.purpose) {
            return None;
        }
        let runtime = Handle::try_current().ok()?;
        let deadline = Instant::from_std(deadline);
        let live = || Instant::now() < deadline && current();
        let (response, secret) = runtime
            .block_on(timeout_at(deadline, async {
                let guard = self.config.read().await;
                if guard.shell_access.targets.get(self.purpose.as_str()) != Some(&self.policy)
                    || !live()
                {
                    return None;
                }
                let client = checked_client(&self.url).await.ok()?;
                if !live() {
                    return None;
                }
                let secret = self
                    .policy
                    .source
                    .resolve(None, None, deadline)
                    .await
                    .ok()?;
                if !live() {
                    return None;
                }
                let response = send_get(client, self.url.clone(), secret.expose())
                    .await
                    .ok()?;
                drop(guard);
                Some((response, secret))
            }))
            .ok()??;
        let fields = self.policy.fields.clone();
        // Inspect the bounded response separately, without replaying the GET.
        Some(Box::new(move || {
            runtime
                .block_on(timeout_at(
                    deadline,
                    read_fields(response, &fields, secret.expose()),
                ))
                .is_ok_and(
                    |result| matches!(result,Ok(Value::Object(selected)) if !selected.is_empty()),
                )
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guided_only_configured_keyring_https_targets() {
        let mut target = CredentialTarget {
            source: CredentialSource::Keyring {
                account: "synthetic".into(),
            },
            url: "https://example.com/status".into(),
            fields: vec!["status".into()],
        };
        assert!(eligible("status", &target).is_some());
        assert!(eligible("../status", &target).is_none());
        target.url = "http://example.com".into();
        assert!(eligible("status", &target).is_none());
        target.url = "https://example.com".into();
        target.source = CredentialSource::Vault {
            name: "synthetic".into(),
        };
        assert!(eligible("status", &target).is_none());
    }
}
