//! Operator-approved credential reads for fixed consumers.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use zeroize::Zeroizing;

use super::{AsyncSecretResolver, DecryptedSecret};

const MAX_SECRET_BYTES: usize = 8 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CredentialSource {
    Vault { name: String },
    Keyring { account: String },
    OnePassword { reference: String },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialTarget {
    pub source: CredentialSource,
    pub url: String,
    pub fields: Vec<String>,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SshConfigSources {
    pub files: Vec<PathBuf>,
    pub include_roots: Vec<PathBuf>,
}

#[derive(Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ShellAccessConfig {
    pub targets: std::collections::BTreeMap<String, CredentialTarget>,
    pub one_password_cli: Option<PathBuf>,
    pub ssh: SshConfigSources,
}

impl std::fmt::Debug for ShellAccessConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShellAccessConfig")
            .field("target_count", &self.targets.len())
            .finish_non_exhaustive()
    }
}

impl CredentialSource {
    pub(crate) async fn resolve(
        &self,
        vault: Option<&dyn AsyncSecretResolver>,
        one_password_cli: Option<&Path>,
        deadline: tokio::time::Instant,
    ) -> Result<DecryptedSecret, &'static str> {
        match self {
            Self::Vault { name } => vault
                .ok_or("Aleph Vault is unavailable")?
                .resolve(name)
                .await
                .map_err(|_| "Aleph Vault could not read the configured entry"),
            Self::Keyring { account } => {
                if !valid_keyring_account(account) {
                    return Err("The configured keyring account is invalid");
                }
                let account = account.clone();
                let cutoff = deadline.min(tokio::time::Instant::now() + Duration::from_secs(15));
                let read = tokio_util::task::AbortOnDropHandle::new(tokio::task::spawn_blocking(
                    move || {
                        if tokio::time::Instant::now() >= cutoff {
                            return Err("OS keyring access timed out");
                        }
                        aleph_client::read_shell_keyring_secret(&account)
                            .map(DecryptedSecret::new)
                            .map_err(|_| "OS keyring entry is missing, unavailable, or locked")
                    },
                ));
                tokio::time::timeout_at(cutoff, read)
                    .await
                    .map_err(|_| "OS keyring access timed out")?
                    .map_err(|_| "OS keyring is unavailable")?
            }
            Self::OnePassword { reference } => {
                read_one_password(
                    one_password_cli.ok_or("1Password CLI is not configured")?,
                    reference,
                )
                .await
            }
        }
    }
}

pub(crate) fn valid_keyring_account(account: &str) -> bool {
    !account.is_empty()
        && account.len() <= 128
        && account
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-@".contains(&byte))
}

async fn read_one_password(path: &Path, reference: &str) -> Result<DecryptedSecret, &'static str> {
    const FAILED: &str = "1Password CLI could not read the configured entry";
    if !valid_one_password_reference(reference) {
        return Err("The configured 1Password reference is invalid");
    }
    let binary = trusted_cli(path)?;
    let mut command = tokio::process::Command::new(binary);
    command
        .args(["read", "--no-newline", "--", reference])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for key in [
        "HOME",
        "USER",
        "XDG_RUNTIME_DIR",
        "XDG_CONFIG_HOME",
        "DBUS_SESSION_BUS_ADDRESS",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "SystemRoot",
        "TEMP",
        "TMPDIR",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    let mut child = command.spawn().map_err(|_| FAILED)?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or(FAILED)?
        .take((MAX_SECRET_BYTES + 1) as u64);
    let mut bytes = Zeroizing::new(Vec::new());
    tokio::time::timeout(Duration::from_secs(15), async {
        stdout.read_to_end(&mut bytes).await.map_err(|_| FAILED)?;
        if bytes.is_empty() || bytes.len() > MAX_SECRET_BYTES {
            return Err(FAILED);
        }
        if !child.wait().await.map_err(|_| FAILED)?.success() {
            return Err(FAILED);
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| FAILED)?;
        Ok(DecryptedSecret::new(text.to_owned()))
    })
    .await
    .map_err(|_| "1Password CLI access timed out")?
}

fn valid_one_password_reference(reference: &str) -> bool {
    reference.len() <= 1024
        && !reference.chars().any(char::is_control)
        && reference.strip_prefix("op://").is_some_and(|path| {
            let parts: Vec<_> = path.split('/').collect();
            matches!(parts.len(), 3 | 4)
                && parts
                    .iter()
                    .all(|part| !part.is_empty() && !matches!(*part, "." | ".."))
        })
}

#[cfg(unix)]
fn trusted_cli(path: &Path) -> Result<PathBuf, &'static str> {
    use std::os::unix::fs::MetadataExt;

    const UNTRUSTED: &str = "1Password CLI requires a trusted absolute installation path";
    if !path.is_absolute()
        || !path.components().all(|part| {
            matches!(
                part,
                std::path::Component::RootDir | std::path::Component::Normal(_)
            )
        })
    {
        return Err(UNTRUSTED);
    }
    // Inspect the configured spelling as well as the final executable: a mutable
    // symlink or parent would invalidate the check of the canonical target.
    let uid = unsafe { libc::geteuid() };
    for (index, entry) in path.ancestors().enumerate() {
        let metadata = std::fs::symlink_metadata(entry).map_err(|_| UNTRUSTED)?;
        if (metadata.uid() != 0 && metadata.uid() != uid)
            || metadata.mode() & 0o022 != 0
            || (index == 0 && (!metadata.is_file() || metadata.mode() & 0o111 == 0))
            || (index > 0 && !metadata.is_dir())
        {
            return Err(UNTRUSTED);
        }
    }
    Ok(path.to_owned())
}

#[cfg(not(unix))]
fn trusted_cli(_: &Path) -> Result<PathBuf, &'static str> {
    Err("1Password CLI installation verification is unavailable on this platform")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_password_references_are_single_items() {
        assert!(valid_one_password_reference(
            "op://QA Vault/Fixture/password"
        ));
        assert!(valid_one_password_reference(
            "op://qa/item/section/password"
        ));
        for invalid in [
            "-",
            "op://qa/item",
            "op://qa/../password",
            "op://qa/item/",
            "op://a/b/c\n",
        ] {
            assert!(!valid_one_password_reference(invalid));
        }
    }

    #[test]
    fn config_debug_omits_entry_selectors() {
        let config: ShellAccessConfig = toml::from_str(
            r#"
            [targets.sample]
            source = {kind = "keyring", account = "qa-account"}
            url = "https://example.com/private"
            fields = ["name"]
        "#,
        )
        .unwrap();
        let debug = format!("{config:?}");
        assert!(!debug.contains("qa-account"));
        assert!(!debug.contains("private"));
    }
}
