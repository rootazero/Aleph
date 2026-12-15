//! Host evidence checked by Core. No field may contain a bearer or a device code.
use super::{HostBinding, TargetLabel};
use chrono::{DateTime, Utc};
use serde::Deserialize;

/// The platform must authenticate this repository snapshot or signer before constructing a plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageTrust {
    SystemRepository([u8; 32]),
    Signed([u8; 32]),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub name: TargetLabel,
    pub version: TargetLabel,
    pub digest: [u8; 32],
    /// Digests in execution order, including lifecycle hooks.
    pub scripts: Vec<[u8; 32]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallPrivileges {
    CurrentUser,
    System,
}

impl InstallPrivileges {
    pub fn label(self) -> &'static str {
        match self {
            Self::CurrentUser => "current user",
            Self::System => "system",
        }
    }
}

/// Independent platform readback of fully installed packages in the transaction.
/// Pending, failed or ambiguous installation states must be reported as Unknown.
pub struct InstalledInventory {
    pub destination: TargetLabel,
    pub privileges: InstallPrivileges,
    pub installer: [u8; 32],
    pub source: TargetLabel,
    pub trust: PackageTrust,
    /// An OS receipt or verified source record must identify the actual bytes.
    /// A name/version inventory alone cannot establish successful installation.
    pub packages: Vec<Artifact>,
}

pub struct VerifiedInstall {
    pub(super) plan: Box<InstallPlan>,
    #[cfg(all(target_os = "linux", feature = "local-shell-auth"))]
    pub(super) temporary: Option<tokio_util::sync::CancellationToken>,
}

impl VerifiedInstall {
    pub(super) fn current(&self) -> bool {
        #[cfg(all(target_os = "linux", feature = "local-shell-auth"))]
        if let Some(cancel) = &self.temporary {
            return !cancel.is_cancelled();
        }
        true
    }
}

/// Resolved by the local source. Never deserialize a plan from tool arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallPlan {
    pub binding: HostBinding,
    pub installer: [u8; 32],
    /// Stable platform installation target, not a caller-supplied path.
    pub destination: TargetLabel,
    pub privileges: InstallPrivileges,
    pub source: TargetLabel,
    pub trust: PackageTrust,
    pub package: Artifact,
    pub dependencies: Vec<Artifact>,
}

impl InstallPlan {
    pub fn installed_proof(self, inventory: &InstalledInventory) -> Option<super::NativeProof> {
        if !self.permits(&self)
            || inventory.installer != self.installer
            || inventory.source != self.source
            || inventory.trust != self.trust
            || inventory.destination != self.destination
            || inventory.privileges != self.privileges
            || inventory.packages.len() != self.dependencies.len() + 1
        {
            return None;
        }
        let mut expected: std::collections::BTreeMap<_, _> = std::iter::once(&self.package)
            .chain(&self.dependencies)
            .map(|a| (a.name.as_str(), a))
            .collect();
        for artifact in &inventory.packages {
            if expected.remove(artifact.name.as_str()) != Some(artifact) {
                return None;
            }
        }
        Some(super::NativeProof::Installed(VerifiedInstall {
            plan: Box::new(self),
            #[cfg(all(target_os = "linux", feature = "local-shell-auth"))]
            temporary: None,
        }))
    }

    pub fn permits(&self, current: &Self) -> bool {
        let (PackageTrust::SystemRepository(root) | PackageTrust::Signed(root)) = self.trust;
        if self.installer == [0; 32] || root == [0; 32] || self.dependencies.len() > 256 {
            return false;
        }
        let mut seen = std::collections::BTreeSet::new();
        std::iter::once(&self.package)
            .chain(&self.dependencies)
            .all(|artifact| {
                artifact.digest != [0; 32]
                    && artifact.scripts.len() <= 64
                    && !artifact.scripts.contains(&[0; 32])
                    && seen.insert(artifact.name.as_str().to_ascii_lowercase())
            })
            && self == current
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    hosts: Hosts,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hosts {
    #[serde(rename = "github.com")]
    github: [Account; 1],
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Account {
    state: String,
    active: bool,
    host: String,
    login: String,
    token_source: String,
    #[serde(default)]
    scopes: String,
    token_expires_at: Option<DateTime<Utc>>,
    #[serde(rename = "gitProtocol")]
    _protocol: String,
    #[serde(default, rename = "refreshable")]
    _refreshable: bool,
    #[serde(rename = "refreshTokenExpiresAt")]
    _refresh_expiry: Option<DateTime<Utc>>,
}

pub(super) fn github_scope(scope: &str) -> bool {
    scope.len() <= 64
        && scope.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && scope
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_:-".contains(&c))
}

pub(super) fn distinct_scopes<'a>(
    scopes: impl Iterator<Item = &'a str>,
    limit: usize,
) -> Option<std::collections::BTreeSet<&'a str>> {
    let mut seen = std::collections::BTreeSet::new();
    for scope in scopes {
        if seen.len() == limit || !github_scope(scope) || !seen.insert(scope) {
            return None;
        }
    }
    (!seen.is_empty()).then_some(seen)
}

pub(super) fn github_login(account: &str) -> bool {
    !account.is_empty()
        && account.len() <= 39
        && !account.starts_with('-')
        && !account.ends_with('-')
        && !account.contains("--")
        && account
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Check the private output of gh auth status --active --no-refresh --json hosts.
/// gh can exit successfully for an empty host map or a failed authentication check.
pub fn verify_account(status: &[u8], host: &str, account: &str, required: &[&str]) -> bool {
    verified_account_expiry(status, host, account, required, None).is_some()
}

/// An absent outer value means verification failed. An absent inner value
/// means gh reported no expiry. Parse the private report exactly once.
pub(super) fn verified_account_expiry(
    status: &[u8],
    host: &str,
    account: &str,
    required: &[&str],
    service: Option<&[&str]>,
) -> Option<Option<DateTime<Utc>>> {
    if status.len() > 16384 || host != "github.com" || !github_login(account) {
        return None;
    }
    let report = serde_json::from_slice::<Report>(status).ok()?;
    let [entry] = report.hosts.github;
    let reported = distinct_scopes(entry.scopes.split(',').map(|s| s.trim_matches(' ')), 64)?;
    if let Some(service) = service {
        if reported != distinct_scopes(service.iter().copied(), 64)? {
            return None;
        }
    }
    (entry.active
        && entry.state == "success"
        && entry.host == host
        && entry.login.eq_ignore_ascii_case(account)
        && entry.token_source == "keyring"
        && entry
            .token_expires_at
            .is_none_or(|expiry| expiry > Utc::now())
        && distinct_scopes(required.iter().copied(), 32)?.is_subset(&reported))
    .then_some(entry.token_expires_at)
}
