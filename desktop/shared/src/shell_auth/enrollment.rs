//! Data signed by the verified local desktop, never by the Panel.

use super::TargetLabel;
use serde::{Deserialize, Serialize};

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod wire;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub use wire::{
    serve_local_enrollment, EnrollmentChannel, EnrollmentEndpoint, EnrollmentOffer, HostEnrollment,
    HostEnrollmentMenu, ReadyHostEnrollment, MAX_CREDENTIAL,
};

/// The private exchange is unavailable on platforms without an accepted transport adapter.
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub fn serve_local_enrollment(
    _endpoint: super::identity::LocalEndpoint<'_>,
    _release: std::sync::Arc<super::identity::VerifiedRelease>,
    _nonce: [u8; 32],
    _retired: tokio_util::sync::CancellationToken,
    _expected_generation: std::num::NonZeroU64,
    _intent: NativeEnrollmentIntent,
    _credential: &str,
) -> Result<std::num::NonZeroU64, super::identity::IdentityError> {
    Err(super::identity::IdentityError::PlatformUnavailable)
}

pub const MAX_ENROLLMENT_CHOICES: usize = 64;
/// Only wakes the next Unix handshake. It carries no identity or authorization.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub const REOPEN_REQUEST: u8 = 1;
pub const ENROLLMENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EnrollmentPurpose {
    Install,
    Unlock {
        purpose: String,
    },
    SshConnect {
        host: String,
        account: String,
    },
    Login {
        host: String,
        account: String,
        scopes: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum BindingAction {
    Enroll,
    Inspect,
    Revoke {
        binding_generation: std::num::NonZeroU64,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnrollmentChallenge {
    pub operation: BindingAction,
    pub nonce: [u8; 32],
    pub installation: [u8; 32],
    pub generation: u64,
    pub operator: String,
    pub requester: String,
    pub os_account: String,
    pub session: String,
    pub connection: String,
    pub purpose: EnrollmentPurpose,
}

impl EnrollmentChallenge {
    /// Re-encode the typed fields in declaration order on both sides. Do not
    /// sign an arbitrary byte buffer provided by an IPC caller.
    pub fn signing_bytes(&self) -> Option<Vec<u8>> {
        let valid = |s: &String| TargetLabel::new(s).is_some();
        if self.generation == 0
            || self.installation == [0; 32]
            || self.nonce == [0; 32]
            || ![
                &self.operator,
                &self.requester,
                &self.os_account,
                &self.session,
                &self.connection,
            ]
            .into_iter()
            .all(valid)
            || !self.purpose.is_valid()
        {
            return None;
        }
        let mut message = b"aleph.shell.enroll.v2\0".to_vec();
        serde_json::to_writer(&mut message, self).ok()?;
        Some(message)
    }
}

impl EnrollmentPurpose {
    fn is_valid(&self) -> bool {
        match self {
            Self::Install => true,
            Self::SshConnect { host, account } => super::ssh::valid(host, account),
            Self::Unlock { purpose } => TargetLabel::new(purpose).is_some(),
            Self::Login {
                host,
                account,
                scopes,
            } => {
                host == "github.com"
                    && super::proof::github_login(account)
                    && !scopes.is_empty()
                    && scopes.len() <= 32
                    && scopes.iter().all(|scope| super::proof::github_scope(scope))
                    && scopes.windows(2).all(|pair| pair[0] < pair[1])
            }
        }
    }
}

/// The signed native host captures these fields in its process before opening the connection.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeEnrollmentIntent {
    operation: BindingAction,
    operator: String,
    requester: String,
    purpose: EnrollmentPurpose,
}

impl NativeEnrollmentIntent {
    pub fn new(
        operation: BindingAction,
        operator: String,
        requester: String,
        mut purpose: EnrollmentPurpose,
    ) -> Option<Self> {
        if let EnrollmentPurpose::Login {
            account, scopes, ..
        } = &mut purpose
        {
            account.make_ascii_lowercase();
            scopes.sort_unstable();
            scopes.dedup();
        }
        let intent = Self {
            operation,
            operator,
            requester,
            purpose,
        };
        intent.is_valid().then_some(intent)
    }

    fn is_valid(&self) -> bool {
        TargetLabel::new(&self.operator).is_some()
            && TargetLabel::new(&self.requester).is_some()
            && self.purpose.is_valid()
    }

    pub fn operator(&self) -> &str {
        &self.operator
    }

    pub fn into_scope(self) -> (BindingAction, String, EnrollmentPurpose) {
        (self.operation, self.requester, self.purpose)
    }

    pub fn matches(&self, challenge: &EnrollmentChallenge, generation: u64) -> bool {
        self.is_valid()
            && generation != 0
            && challenge.generation == generation
            && self.operation == challenge.operation
            && self.operator == challenge.operator
            && self.requester == challenge.requester
            && self.purpose == challenge.purpose
    }
}

/// DER-encoded ECDSA P-256 signature. The verification key comes from the
/// authenticated host session and never from this untrusted response.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostProof {
    pub signature: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> EnrollmentChallenge {
        EnrollmentChallenge {
            operation: BindingAction::Enroll,
            nonce: [1; 32],
            installation: [2; 32],
            generation: 3,
            operator: "alice".into(),
            requester: "bob".into(),
            os_account: "os-1".into(),
            session: "session-1".into(),
            connection: "connection-1".into(),
            purpose: EnrollmentPurpose::Unlock {
                purpose: "demo".into(),
            },
        }
    }

    #[test]
    fn native_intent_binds_management_generation_and_every_scope_field() {
        let mut challenge = fixture();
        challenge.operation = BindingAction::Revoke {
            binding_generation: 19.try_into().unwrap(),
        };
        challenge.purpose = EnrollmentPurpose::Login {
            host: "github.com".into(),
            account: "bob".into(),
            scopes: vec!["read:user".into()],
        };
        let intent = NativeEnrollmentIntent::new(
            challenge.operation,
            challenge.operator.clone(),
            challenge.requester.clone(),
            EnrollmentPurpose::Login {
                host: "github.com".into(),
                account: "BOB".into(),
                scopes: vec!["read:user".into(), "read:user".into()],
            },
        )
        .unwrap();
        assert!(intent.matches(&challenge, 3));
        assert!(!intent.matches(&challenge, 4));
        let changes: [fn(&mut EnrollmentChallenge); 8] = [
            |c| c.operation = BindingAction::Enroll,
            |c| c.operation = BindingAction::Inspect,
            |c| {
                c.operation = BindingAction::Revoke {
                    binding_generation: 18.try_into().unwrap(),
                }
            },
            |c| c.operator = "carol".into(),
            |c| c.requester = "carol".into(),
            |c| {
                if let EnrollmentPurpose::Login { host, .. } = &mut c.purpose {
                    *host = "elsewhere".into()
                }
            },
            |c| {
                if let EnrollmentPurpose::Login { account, .. } = &mut c.purpose {
                    *account = "carol".into()
                }
            },
            |c| {
                if let EnrollmentPurpose::Login { scopes, .. } = &mut c.purpose {
                    scopes.push("repo".into())
                }
            },
        ];
        for change in changes {
            let mut changed = challenge.clone();
            change(&mut changed);
            assert!(!intent.matches(&changed, 3));
        }
    }

    #[test]
    fn shell_operator_login_challenge_cannot_bind_an_invalid_account() {
        let mut challenge = fixture();
        for login in [
            "alice@example.com",
            "-alice",
            "a--b",
            "alice-",
            &"a".repeat(40),
        ] {
            challenge.purpose = EnrollmentPurpose::Login {
                host: "github.com".into(),
                account: login.into(),
                scopes: vec!["read:user".into()],
            };
            assert!(challenge.signing_bytes().is_none(), "{login}");
        }
    }

    #[test]
    fn shell_operator_challenge_binds_every_field() {
        let challenge = fixture();
        let bytes = challenge.signing_bytes().unwrap();
        assert!(bytes.starts_with(b"aleph.shell.enroll.v2\0"));
        let changes: [fn(&mut EnrollmentChallenge); 11] = [
            |c| c.operation = BindingAction::Inspect,
            |c| {
                c.operation = BindingAction::Revoke {
                    binding_generation: 1.try_into().unwrap(),
                }
            },
            |c| c.nonce[0] += 1,
            |c| c.installation[0] += 1,
            |c| c.generation += 1,
            |c| c.operator.push('x'),
            |c| c.requester.push('x'),
            |c| c.os_account.push('x'),
            |c| c.session.push('x'),
            |c| c.connection.push('x'),
            |c| c.purpose = EnrollmentPurpose::Install,
        ];
        for change in changes {
            let mut other = challenge.clone();
            change(&mut other);
            assert_ne!(bytes, other.signing_bytes().unwrap());
        }
        let mut invalid = challenge;
        invalid.requester = "x\ny".into();
        assert!(invalid.signing_bytes().is_none());
        invalid.requester = "a".repeat(129);
        assert!(invalid.signing_bytes().is_none());
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) mod host;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub use host::{LocalShellHost, RestrictedShellCatalog};
