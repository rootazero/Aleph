//! Separate GitHub device and browser authorization with independent protected-store readback.
#[cfg(any(windows, test))]
mod callback;
#[cfg(windows)]
pub(super) mod windows;

use super::proof::distinct_scopes;
use super::protected_use::Protection;
use super::{
    NativeProof, NativeRequest, NativeStatus, NativeTarget, OperatorSession,
    ReleasedProtectedOperation, TargetLabel,
};
use chrono::{DateTime, Utc};
use std::time::{Duration, Instant};

pub(super) const DEVICE_URL: &str = "https://github.com/login/device";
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
    grant_expiry: Option<DateTime<Utc>>,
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
            grant_expiry: grant.expires_at,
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
        proof.expires_at = proof.expires_at.into_iter().chain(self.grant_expiry).min();
        if proof.expires_at.is_some_and(|expiry| expiry <= Utc::now()) {
            return None;
        }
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
        let cli_expiry = super::proof::verified_account_expiry(
            private_status,
            host.as_str(),
            account.as_str(),
            &required,
            Some(readback.service.scopes),
        )?;
        Some(VerifiedAccount {
            target: self.clone(),
            observed_at: readback.store_observed_at,
            expires_at: cli_expiry
                .into_iter()
                .chain(readback.service.expires_at)
                .min(),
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
    pub(super) fn is_current(&self) -> bool {
        recent(self.observed_at)
            && self.expires_at.is_none_or(|expiry| expiry > Utc::now())
            && self.protection.as_ref().is_none_or(Protection::current)
    }

    pub(super) fn matches(&self, target: &NativeTarget, after_release: bool) -> bool {
        &self.target == target && self.protection.is_some() == after_release && self.is_current()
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

    fn fixture() -> (NativeTarget, OperatorSession) {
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
        (target, operator)
    }

    #[test]
    fn github_readback_cannot_extend_the_saved_grant() {
        let (target, operator) = fixture();
        let current = |action: &mut dyn FnMut() -> bool| action();
        let login = crate::shell_auth::proof_tests::released(&target, &operator)
            .begin_github(DEVICE_URL, &[2; 32], &[3; 32], current, |_| true)
            .unwrap();
        let expires = Utc::now() + chrono::Duration::seconds(30);
        let initial = GitHubGrantReadback {
            host: "github.com",
            login: "alice",
            scopes: &["read:org"],
            expires_at: Some(expires),
            observed_at: Instant::now(),
        };
        let saved = login.save(&initial, current, |_| true).unwrap();
        let status = json!({"hosts": {"github.com": [{
            "state": "success", "active": true, "host": "github.com", "login": "alice",
            "tokenSource": "keyring", "scopes": "read:org", "gitProtocol": "https"
        }]}});
        let readback = GitHubReadback {
            operator: &operator,
            store_observed_at: Instant::now(),
            service: GitHubGrantReadback {
                observed_at: Instant::now(),
                expires_at: None,
                ..initial
            },
            executable_digest: [2; 32],
            protected_profile: Some([3; 32]),
            plaintext_fallback: false,
        };
        let Some(NativeProof::Account(proof)) =
            saved.verify(&serde_json::to_vec(&status).unwrap(), &readback)
        else {
            panic!("valid readback rejected")
        };
        assert_eq!(proof.expires_at, Some(expires));
    }

    #[test]
    fn github_recovery_requires_consistent_status_and_service_scopes() {
        let (target, operator) = fixture();
        let expires = Utc::now() + chrono::Duration::seconds(30);
        let accepts = |status_scopes, service_scopes| {
            let status = json!({"hosts": {"github.com": [{
                "state": "success", "active": true, "host": "github.com", "login": "alice",
                "tokenSource": "keyring", "scopes": status_scopes, "gitProtocol": "https",
                "tokenExpiresAt": expires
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
            let Some(NativeProof::Account(account)) =
                target.account_proof(&serde_json::to_vec(&status).unwrap(), &readback)
            else {
                return false;
            };
            assert_eq!(account.expires_at, Some(expires));
            true
        };

        assert!(accepts("read:org", &["read:org"]));
        assert!(accepts("repo, read:org", &["read:org", "repo"]));
        assert!(!accepts("repo, read:org", &["read:org"]));
        assert!(!accepts("read:org", &["read:org", "repo"]));
    }
    #[test]
    fn guided_login_wrong_account() {
        let (target, operator) = fixture();
        for (login, scopes) in [("other", "read:org"), ("alice", "repo")] {
            let released = crate::shell_auth::proof_tests::released(&target, &operator);
            let current = |action: &mut dyn FnMut() -> bool| action();
            let login_attempt = released
                .begin_github(DEVICE_URL, &[2; 32], &[3; 32], current, |_| true)
                .unwrap();
            let grant = GitHubGrantReadback {
                host: "github.com",
                login,
                scopes: &[scopes],
                expires_at: None,
                observed_at: Instant::now(),
            };
            let status = login_attempt
                .save(&grant, current, |_| panic!("unexpected write"))
                .err()
                .unwrap();
            assert_ne!(status, NativeStatus::Verified);
        }
    }

    #[test]
    fn guided_callback_once() {
        let mut callback =
            callback::Loopback::bind(Instant::now() + Duration::from_secs(3)).unwrap();
        let request = format!(
            "GET /oauth/callback?code=syntheticMarker&state={} HTTP/1.1\r\nHost: {}\r\n\r\n",
            callback.state(),
            callback.address()
        );
        let accepted = (0..2).filter(|_| callback.accept(&request).is_ok()).count();
        assert_eq!(accepted, 1);
    }

    #[test]
    fn guided_no_plaintext_fallback() {
        let (target, operator) = fixture();
        let released = crate::shell_auth::proof_tests::released(&target, &operator);
        let current = |effect: &mut dyn FnMut() -> bool| effect();
        let login = released
            .begin_github(DEVICE_URL, &[2; 32], &[3; 32], current, |_| true)
            .unwrap();
        let grant = GitHubGrantReadback {
            host: "github.com",
            login: "alice",
            scopes: &["read:org"],
            expires_at: None,
            observed_at: Instant::now(),
        };
        let mut writes = 0;
        let result = login.save(&grant, current, |digest| {
            assert_eq!(digest, &[3; 32]);
            writes += 1;
            false
        });
        assert!(matches!(result, Err(NativeStatus::Unknown)));
        assert_eq!(writes, 1);
        let status=br#"{"hosts":{"github.com":[{"state":"success","active":true,"host":"github.com","login":"alice","tokenSource":"keyring","scopes":"read:org","gitProtocol":"https"}]}}"#;
        let readback = GitHubReadback {
            operator: &operator,
            service: grant,
            executable_digest: [2; 32],
            protected_profile: Some([3; 32]),
            store_observed_at: grant.observed_at,
            plaintext_fallback: true,
        };
        assert!(target.account_proof(status, &readback).is_none());
        assert!(target
            .account_proof(
                br#"{"hosts":{}}"#,
                &GitHubReadback {
                    plaintext_fallback: false,
                    ..readback
                }
            )
            .is_none());
    }
}
