//! Private GitHub device authorization and independent protected-store readback.

use super::proof::distinct_scopes;
use super::protected_use::Protection;
use super::{
    verify_account, NativeProof, NativeRequest, NativeStatus, NativeTarget, OperatorSession,
    ReleasedProtectedOperation, TargetLabel,
};
use chrono::{DateTime, Utc};
use std::time::{Duration, Instant};

const DEVICE_URL: &str = "https://github.com/login/device";
const OBSERVATION_MAX_AGE: Duration = Duration::from_secs(60);

/// Service evidence from the authenticated GitHub response, without a bearer or device code.
#[derive(Clone, Copy)]
pub struct GitHubGrantReadback<'a> {
    pub host: &'a str,
    pub login: &'a str,
    pub scopes: &'a [&'a str],
    pub expires_at: Option<DateTime<Utc>>,
    pub observed_at: Instant,
}

/// Read the OS store under the bound login and check the service using the
/// credential just read from that store. CLI status alone cannot supply this.
#[derive(Clone, Copy)]
pub struct GitHubReadback<'a> {
    pub operator: &'a OperatorSession,
    pub service: GitHubGrantReadback<'a>,
    pub executable_digest: [u8; 32],
    pub protected_profile: Option<[u8; 32]>,
    pub store_observed_at: Instant,
    pub plaintext_fallback: bool,
}

pub struct ReleasedGitHubLogin {
    operation: ReleasedProtectedOperation,
    opened_at: Instant,
}

pub struct PendingGitHubReadback {
    operation: ReleasedProtectedOperation,
    saved_at: Instant,
}

pub struct VerifiedAccount {
    target: NativeTarget,
    observed_at: Instant,
    expires_at: Option<DateTime<Utc>>,
    protection: Option<Protection>,
}

impl ReleasedProtectedOperation {
    /// Open the fixed GitHub device page only after the signed client and
    /// compatible protected profile have been verified by the trusted host.
    /// Keep private codes inside the isolated surface.
    pub fn begin_github(
        self,
        verification_url: &str,
        verified_executable: &[u8; 32],
        verified_protected_profile: &[u8; 32],
        live_authority: impl FnOnce(&mut dyn FnMut() -> bool) -> bool,
        open: impl FnOnce(&str) -> bool,
    ) -> Option<ReleasedGitHubLogin> {
        let NativeRequest::GitHubLogin {
            executable_digest,
            profile_digest,
            ..
        } = &self.target.operation
        else {
            return None;
        };
        if verification_url != DEVICE_URL
            || verified_executable != executable_digest
            || verified_protected_profile != profile_digest
            || !self.under_live_authority(live_authority, || open(DEVICE_URL))
        {
            return None;
        }
        Some(ReleasedGitHubLogin {
            operation: self,
            opened_at: Instant::now(),
        })
    }
}

impl ReleasedGitHubLogin {
    /// Save the independently checked grant under fresh Core and operator
    /// authority. The caller retains the exact grant and uses the protected OS
    /// store exclusively. Failure leaves the external result unknown.
    pub fn save(
        self,
        grant: &GitHubGrantReadback<'_>,
        live_authority: impl FnOnce(&mut dyn FnMut() -> bool) -> bool,
        save_to_protected_store: impl FnOnce(&[u8; 32]) -> bool,
    ) -> Result<PendingGitHubReadback, NativeStatus> {
        let NativeRequest::GitHubLogin { profile_digest, .. } = &self.operation.target.operation
        else {
            return Err(NativeStatus::Unknown);
        };
        if grant.observed_at < self.opened_at
            || !self.operation.under_live_authority(live_authority, || {
                grant.matches(&self.operation.target, true)
                    && save_to_protected_store(profile_digest)
            })
        {
            return Err(NativeStatus::Unknown);
        }
        Ok(PendingGitHubReadback {
            operation: self.operation,
            saved_at: Instant::now(),
        })
    }
}

impl PendingGitHubReadback {
    pub fn verify(
        self,
        private_status: &[u8],
        readback: &GitHubReadback<'_>,
    ) -> Option<NativeProof> {
        if readback.operator != &self.operation.operator
            || readback.store_observed_at < self.saved_at
            || !self.operation.protection.current()
        {
            return None;
        }
        let mut proof =
            self.operation
                .target
                .verify_github_readback(private_status, readback, true)?;
        proof.protection = Some(self.operation.protection);
        Some(NativeProof::Account(proof))
    }
}

impl NativeTarget {
    /// Read-only verification of an existing GitHub login, including recovery.
    /// This does not grant permission to repeat an unsettled authorization.
    pub fn account_proof(
        &self,
        private_status: &[u8],
        readback: &GitHubReadback<'_>,
    ) -> Option<NativeProof> {
        self.verify_github_readback(private_status, readback, false)
            .map(NativeProof::Account)
    }

    fn verify_github_readback(
        &self,
        private_status: &[u8],
        readback: &GitHubReadback<'_>,
        exact_scopes: bool,
    ) -> Option<VerifiedAccount> {
        let NativeRequest::GitHubLogin {
            host,
            account,
            scopes,
            executable_digest,
            profile_digest,
        } = &self.operation
        else {
            return None;
        };
        if !self.valid()
            || self.binding.identity().is_none()
            || readback.operator.binding() != &self.binding
            || readback.plaintext_fallback
            || readback.executable_digest != *executable_digest
            || readback.protected_profile != Some(*profile_digest)
            || !recent(readback.store_observed_at)
            || readback.service.observed_at < readback.store_observed_at
            || !readback.service.matches(self, exact_scopes)
        {
            return None;
        }
        let required: Vec<_> = scopes.iter().map(TargetLabel::as_str).collect();
        if !verify_account(private_status, host.as_str(), account.as_str(), &required) {
            return None;
        }
        // A scope present in just one observation cannot identify the same grant.
        let status: serde_json::Value = serde_json::from_slice(private_status).ok()?;
        let reported = status["hosts"]["github.com"][0]["scopes"]
            .as_str()?
            .split(',')
            .map(|scope| scope.trim_matches(' '));
        if distinct_scopes(reported, 64)?
            != distinct_scopes(readback.service.scopes.iter().copied(), 64)?
        {
            return None;
        }
        Some(VerifiedAccount {
            target: self.clone(),
            observed_at: readback.store_observed_at,
            expires_at: readback.service.expires_at,
            protection: None,
        })
    }
}

impl GitHubGrantReadback<'_> {
    fn matches(&self, target: &NativeTarget, exact_scopes: bool) -> bool {
        let NativeRequest::GitHubLogin {
            host,
            account,
            scopes,
            ..
        } = &target.operation
        else {
            return false;
        };
        self.host == host.as_str()
            && self.login.eq_ignore_ascii_case(account.as_str())
            && recent(self.observed_at)
            && self.expires_at.is_none_or(|expiry| expiry > Utc::now())
            && distinct_scopes(self.scopes.iter().copied(), 64).is_some_and(|granted| {
                (!exact_scopes || granted.len() == scopes.len())
                    && scopes.iter().all(|scope| granted.contains(scope.as_str()))
            })
    }
}

impl VerifiedAccount {
    pub(super) fn matches(&self, target: &NativeTarget, after_release: bool) -> bool {
        &self.target == target
            && recent(self.observed_at)
            && self.expires_at.is_none_or(|expiry| expiry > Utc::now())
            && match &self.protection {
                Some(protection) => after_release && protection.current(),
                None => !after_release,
            }
    }
}

fn recent(observed_at: Instant) -> bool {
    Instant::now()
        .checked_duration_since(observed_at)
        .is_some_and(|age| age < OBSERVATION_MAX_AGE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell_auth::HostBinding;
    use serde_json::json;

    #[test]
    fn github_recovery_requires_consistent_status_and_service_scopes() {
        let label = |value| TargetLabel::new(value).unwrap();
        let binding = HostBinding::new("host", "operator")
            .unwrap()
            .with_identity([1; 32], "account-incarnation")
            .unwrap();
        let operator = OperatorSession::new(binding.clone(), "session").unwrap();
        let target = NativeTarget {
            binding,
            operation: NativeRequest::GitHubLogin {
                host: label("github.com"),
                account: label("alice"),
                scopes: vec![label("read:org")],
                executable_digest: [2; 32],
                profile_digest: [3; 32],
            },
        };
        let accepts = |status_scopes, service_scopes| {
            let status = json!({"hosts": {"github.com": [{
                "state": "success", "active": true, "host": "github.com", "login": "alice",
                "tokenSource": "keyring", "scopes": status_scopes, "gitProtocol": "https"
            }]}});
            let store_observed_at = Instant::now();
            let readback = GitHubReadback {
                operator: &operator,
                service: GitHubGrantReadback {
                    host: "github.com",
                    login: "alice",
                    scopes: service_scopes,
                    expires_at: None,
                    observed_at: Instant::now(),
                },
                executable_digest: [2; 32],
                protected_profile: Some([3; 32]),
                store_observed_at,
                plaintext_fallback: false,
            };
            target
                .account_proof(&serde_json::to_vec(&status).unwrap(), &readback)
                .is_some()
        };

        assert!(accepts("read:org", &["read:org"]));
        assert!(accepts("repo, read:org", &["read:org", "repo"]));
        assert!(!accepts("repo, read:org", &["read:org"]));
        assert!(!accepts("read:org", &["read:org", "repo"]));
    }
}
