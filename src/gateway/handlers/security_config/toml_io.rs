//! TOML I/O helpers for security configuration.

use std::path::Path;

use super::{
    CustomLeakPattern, CustomPiiRule, CustomPiiSeverity, CustomRiskPattern, PiiAction,
    SecretsProtectionConfig, SecurityConfig, ShellSecurityConfig, VirtualKeyEntry,
};
use crate::config::patcher::ConfigPatcher;

/// Update the canonical config file under the advisory lock and replace it
/// atomically.
///
/// The security sections used to be written with an unlocked
/// read-modify-write cycle and a plain file write, so a concurrent save could
/// be lost and the owner-only permissions of the config could be replaced by
/// the umask default. Both are closed here: the cycle runs under the same
/// lock the canonical config save uses (`<config>.lock`), and the file is
/// replaced atomically with `0600`.
///
/// The edit runs against the parsed document and may fail. A failed edit
/// leaves the file untouched — there is no partial commit.
pub(super) fn update_config_toml<F, T>(path: &Path, edit: F) -> Result<T, String>
where
    F: FnOnce(&mut toml::Table) -> Result<T, String>,
{
    let lock_path = path.with_extension("lock");
    crate::utils::atomic_io::with_file_lock(&lock_path, |_| -> std::io::Result<T> {
        let contents = std::fs::read_to_string(path)
            .map_err(|e| std::io::Error::other(format!("Failed to read config: {e}")))?;
        let mut doc: toml::Table = toml::from_str(&contents)
            .map_err(|e| std::io::Error::other(format!("Failed to parse config: {e}")))?;
        let result = edit(&mut doc).map_err(std::io::Error::other)?;
        let new_contents = toml::to_string_pretty(&doc)
            .map_err(|e| std::io::Error::other(format!("Failed to serialize config: {e}")))?;
        crate::utils::atomic_io::write_atomic(path, new_contents.as_bytes())
            .map_err(|e| std::io::Error::other(format!("Failed to write config: {e}")))?;
        Ok(result)
    })
    .map_err(|e| e.to_string())
}

fn read_config_document(patcher: &ConfigPatcher) -> Option<toml::Table> {
    std::fs::read_to_string(patcher.config_path())
        .ok()?
        .parse::<toml::Table>()
        .ok()
}

fn gateway_host_from_document(doc: &toml::Table) -> Option<String> {
    doc.get("gateway")
        .and_then(toml::Value::as_table)
        .and_then(|gateway| gateway.get("host"))
        .and_then(toml::Value::as_str)
        .map(String::from)
}

fn apply_gateway_host_to_document(doc: &mut toml::Table, host: &str) {
    let gateway = doc
        .entry("gateway".to_string())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if let toml::Value::Table(table) = gateway {
        table.insert("host".to_string(), toml::Value::String(host.to_string()));
    }
}

/// Read gateway.host from the config TOML file on disk.
pub(super) fn read_gateway_host_from_config(patcher: &ConfigPatcher) -> String {
    read_config_document(patcher)
        .as_ref()
        .and_then(gateway_host_from_document)
        .unwrap_or_else(|| "127.0.0.1".to_string())
}
/// Read SSRF settings from the canonical top-level `[ssrf]` section
/// (`crate::security::ssrf::SsrfPolicy`) — the same section the runtime
/// consumes when building the `WebFetch` SSRF guard.
///
/// Returns `(enabled, allow_private_network, max_redirects, allowed_hosts,
/// blocked_hosts)`.
fn ssrf_config_from_document(table: &toml::Table) -> (bool, bool, u8, Vec<String>, Vec<String>) {
    // Canonical defaults (mirror SsrfPolicy::default()).
    let mut enabled = true;
    let mut allow_private = false;
    let mut max_redirects: u8 = 5;
    let mut allowed: Vec<String> = Vec::new();
    let mut blocked: Vec<String> = Vec::new();

    // Overlay helper: applies an SSRF-shaped table over the running values.
    // `private_key` differs between the canonical section and the legacy one.
    let mut overlay = |ssrf: &toml::Table, private_key: &str| {
        if let Some(v) = ssrf.get("enabled").and_then(|v| v.as_bool()) {
            enabled = v;
        }
        if let Some(v) = ssrf.get(private_key).and_then(|v| v.as_bool()) {
            allow_private = v;
        }
        if let Some(v) = ssrf.get("max_redirects").and_then(|v| v.as_integer()) {
            max_redirects = v.clamp(0, i64::from(u8::MAX)) as u8;
        }
        if let Some(a) = ssrf.get("allowed_hosts").and_then(|v| v.as_array()) {
            allowed = a
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect();
        }
        if let Some(a) = ssrf.get("blocked_hosts").and_then(|v| v.as_array()) {
            blocked = a
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect();
        }
    };

    // Canonical `[ssrf]` first.
    if let Some(ssrf) = table.get("ssrf").and_then(|v| v.as_table()) {
        overlay(ssrf, "allow_private_network");
    }
    // Legacy `[security.ssrf]` overrides (matches the config-load bridge so the
    // panel reflects effective runtime values for un-migrated configs).
    if let Some(ssrf) = table
        .get("security")
        .and_then(|v| v.as_table())
        .and_then(|s| s.get("ssrf"))
        .and_then(|v| v.as_table())
    {
        overlay(ssrf, "allow_tool_private_network");
    }

    (enabled, allow_private, max_redirects, allowed, blocked)
}

pub(super) fn read_ssrf_config_from_toml(
    patcher: &ConfigPatcher,
) -> (bool, bool, u8, Vec<String>, Vec<String>) {
    read_config_document(patcher)
        .as_ref()
        .map(ssrf_config_from_document)
        .unwrap_or((true, false, 5, Vec::new(), Vec::new()))
}

/// Read shell security settings from the canonical flat `[security]` section
/// (`crate::config::types::ShellSecurityConfig`) — the same section consumed
/// by `SecurityKernel::from_config` at boot.
fn shell_security_from_document(table: &toml::Table) -> ShellSecurityConfig {
    if let Some(shell) = table.get("security").and_then(toml::Value::as_table) {
        let enable = shell
            .get("enable_custom_patterns")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false);
        let read_patterns = |key: &str| {
            shell
                .get(key)
                .and_then(toml::Value::as_array)
                .map(|patterns| {
                    patterns
                        .iter()
                        .filter_map(|value| {
                            value.as_table().map(|pattern| CustomRiskPattern {
                                pattern: pattern
                                    .get("pattern")
                                    .and_then(toml::Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                                reason: pattern
                                    .get("reason")
                                    .and_then(toml::Value::as_str)
                                    .map(String::from),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        return ShellSecurityConfig {
            enable_custom_patterns: enable,
            custom_blocked: read_patterns("custom_blocked"),
            custom_danger: read_patterns("custom_danger"),
        };
    }
    ShellSecurityConfig::default()
}

pub(super) fn read_shell_security_from_toml(patcher: &ConfigPatcher) -> ShellSecurityConfig {
    read_config_document(patcher)
        .as_ref()
        .map(shell_security_from_document)
        .unwrap_or_default()
}

/// Read custom PII rules from [[`privacy.custom_rules`]] entries.
fn custom_pii_rules_from_document(table: &toml::Table) -> Vec<CustomPiiRule> {
    table
        .get("privacy")
        .and_then(toml::Value::as_table)
        .and_then(|privacy| privacy.get("custom_rules"))
        .and_then(toml::Value::as_array)
        .map(|rules| {
            rules
                .iter()
                .filter_map(|value| {
                    value.as_table().map(|rule| CustomPiiRule {
                        name: rule
                            .get("name")
                            .and_then(toml::Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        pattern: rule
                            .get("pattern")
                            .and_then(toml::Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        placeholder: rule
                            .get("placeholder")
                            .and_then(toml::Value::as_str)
                            .unwrap_or("[CUSTOM_PII]")
                            .to_string(),
                        severity: match rule.get("severity").and_then(toml::Value::as_str) {
                            Some("low") => CustomPiiSeverity::Low,
                            Some("high") => CustomPiiSeverity::High,
                            Some("critical") => CustomPiiSeverity::Critical,
                            _ => CustomPiiSeverity::Medium,
                        },
                        action: match rule.get("action").and_then(toml::Value::as_str) {
                            Some("warn") => PiiAction::Warn,
                            Some("off") => PiiAction::Off,
                            _ => PiiAction::Block,
                        },
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn read_custom_pii_rules_from_toml(patcher: &ConfigPatcher) -> Vec<CustomPiiRule> {
    read_config_document(patcher)
        .as_ref()
        .map(custom_pii_rules_from_document)
        .unwrap_or_default()
}

/// Read secret protection from [`secrets_config`] section.
fn secrets_protection_from_document(table: &toml::Table) -> SecretsProtectionConfig {
    let Some(secrets) = table.get("secrets_config").and_then(toml::Value::as_table) else {
        return SecretsProtectionConfig::default();
    };
    let virtual_keys = secrets
        .get("virtual_keys")
        .and_then(toml::Value::as_table)
        .map(|entries| {
            entries
                .iter()
                .map(|(alias, secret_name)| VirtualKeyEntry {
                    alias: alias.clone(),
                    secret_name: secret_name.as_str().unwrap_or("").to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    let custom_leak_patterns = secrets
        .get("custom_leak_patterns")
        .and_then(toml::Value::as_array)
        .map(|patterns| {
            patterns
                .iter()
                .filter_map(|value| {
                    value.as_table().map(|pattern| CustomLeakPattern {
                        name: pattern
                            .get("name")
                            .and_then(toml::Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        pattern: pattern
                            .get("pattern")
                            .and_then(toml::Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    SecretsProtectionConfig {
        virtual_keys,
        custom_leak_patterns,
    }
}

pub(super) fn read_secrets_protection_from_toml(
    patcher: &ConfigPatcher,
) -> SecretsProtectionConfig {
    read_config_document(patcher)
        .as_ref()
        .map(secrets_protection_from_document)
        .unwrap_or_default()
}

/// Write SSRF settings to the canonical top-level `[ssrf]` section
/// (`crate::security::ssrf::SsrfPolicy`).
///
/// `SsrfPolicy` has no per-field serde defaults, so a partially-populated
/// `[ssrf]` table would fail to deserialize at config load. We therefore
/// always write the full set of fields, preserving the panel-unmanaged
/// `strip_auth_on_cross_origin` (defaulting to `true`) from any existing value.
/// The legacy nested `[security.ssrf]` table is removed if present.
fn apply_ssrf_config_to_document(doc: &mut toml::Table, config: &SecurityConfig) {
    // Preserve the panel-unmanaged field from any existing [ssrf] table.
    let strip_auth = doc
        .get("ssrf")
        .and_then(|v| v.as_table())
        .and_then(|t| t.get("strip_auth_on_cross_origin"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    // Drop the legacy nested [security.ssrf] table — the runtime never read it.
    if let Some(toml::Value::Table(sec_table)) = doc.get_mut("security") {
        sec_table.remove("ssrf");
    }

    let ssrf = doc
        .entry("ssrf".to_string())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));

    if let toml::Value::Table(ssrf_table) = ssrf {
        ssrf_table.insert(
            "enabled".to_string(),
            toml::Value::Boolean(config.ssrf_enabled),
        );
        ssrf_table.insert(
            "allow_private_network".to_string(),
            toml::Value::Boolean(config.ssrf_allow_private_network),
        );
        ssrf_table.insert(
            "max_redirects".to_string(),
            toml::Value::Integer(i64::from(config.ssrf_max_redirects)),
        );
        ssrf_table.insert(
            "allowed_hosts".to_string(),
            toml::Value::Array(
                config
                    .ssrf_allowed_hosts
                    .iter()
                    .map(|s| toml::Value::String(s.clone()))
                    .collect(),
            ),
        );
        ssrf_table.insert(
            "blocked_hosts".to_string(),
            toml::Value::Array(
                config
                    .ssrf_blocked_hosts
                    .iter()
                    .map(|s| toml::Value::String(s.clone()))
                    .collect(),
            ),
        );
        ssrf_table.insert(
            "strip_auth_on_cross_origin".to_string(),
            toml::Value::Boolean(strip_auth),
        );
    }
}

/// Write shell security settings to the canonical flat `[security]` section
/// (`crate::config::types::ShellSecurityConfig`). Any legacy nested
/// `[security.shell]` sub-table is removed.
fn apply_shell_security_to_document(doc: &mut toml::Table, shell_security: &ShellSecurityConfig) {
    let pattern_array = |patterns: &[CustomRiskPattern]| -> Vec<toml::Value> {
        patterns
            .iter()
            .map(|p| {
                let mut table = toml::Table::new();
                table.insert(
                    "pattern".to_string(),
                    toml::Value::String(p.pattern.clone()),
                );
                if let Some(ref reason) = p.reason {
                    table.insert("reason".to_string(), toml::Value::String(reason.clone()));
                }
                toml::Value::Table(table)
            })
            .collect()
    };

    let security = doc
        .entry("security".to_string())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));

    if let toml::Value::Table(sec_table) = security {
        // Remove the legacy nested table — the runtime reads [security] flat.
        sec_table.remove("shell");

        sec_table.insert(
            "enable_custom_patterns".to_string(),
            toml::Value::Boolean(shell_security.enable_custom_patterns),
        );

        for (key, patterns) in [
            ("custom_blocked", &shell_security.custom_blocked),
            ("custom_danger", &shell_security.custom_danger),
        ] {
            let arr = pattern_array(patterns);
            if !arr.is_empty() {
                sec_table.insert(key.to_string(), toml::Value::Array(arr));
            } else {
                sec_table.remove(key);
            }
        }
        // custom_safe was a no-op control (the sandbox hook never honored a
        // Safe verdict); strip any stale value left by older versions.
        sec_table.remove("custom_safe");
    }
}

/// Write custom PII rules to [[`privacy.custom_rules`]] section.
fn apply_custom_pii_rules_to_document(doc: &mut toml::Table, rules: &[CustomPiiRule]) {
    let privacy = doc
        .entry("privacy".to_string())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));

    if let toml::Value::Table(priv_table) = privacy {
        let rules_arr: Vec<toml::Value> = rules
            .iter()
            .map(|r| {
                let mut table = toml::Table::new();
                table.insert("name".to_string(), toml::Value::String(r.name.clone()));
                table.insert(
                    "pattern".to_string(),
                    toml::Value::String(r.pattern.clone()),
                );
                table.insert(
                    "placeholder".to_string(),
                    toml::Value::String(r.placeholder.clone()),
                );
                table.insert(
                    "severity".to_string(),
                    toml::Value::String(
                        match r.severity {
                            CustomPiiSeverity::Low => "low",
                            CustomPiiSeverity::Medium => "medium",
                            CustomPiiSeverity::High => "high",
                            CustomPiiSeverity::Critical => "critical",
                        }
                        .to_string(),
                    ),
                );
                table.insert(
                    "action".to_string(),
                    toml::Value::String(
                        match r.action {
                            PiiAction::Block => "block",
                            PiiAction::Warn => "warn",
                            PiiAction::Off => "off",
                        }
                        .to_string(),
                    ),
                );
                toml::Value::Table(table)
            })
            .collect();

        if !rules_arr.is_empty() {
            priv_table.insert("custom_rules".to_string(), toml::Value::Array(rules_arr));
        } else {
            priv_table.remove("custom_rules");
        }
    }
}

/// Write secret protection to [`secrets_config`] section.
fn apply_secrets_protection_to_document(doc: &mut toml::Table, secrets: &SecretsProtectionConfig) {
    let secrets_config = doc
        .entry("secrets_config".to_string())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));

    if let toml::Value::Table(sec_table) = secrets_config {
        let mut vkeys = toml::Table::new();
        for entry in &secrets.virtual_keys {
            vkeys.insert(
                entry.alias.clone(),
                toml::Value::String(entry.secret_name.clone()),
            );
        }
        if !vkeys.is_empty() {
            sec_table.insert("virtual_keys".to_string(), toml::Value::Table(vkeys));
        } else {
            sec_table.remove("virtual_keys");
        }

        let patterns: Vec<toml::Value> = secrets
            .custom_leak_patterns
            .iter()
            .map(|p| {
                let mut table = toml::Table::new();
                table.insert("name".to_string(), toml::Value::String(p.name.clone()));
                table.insert(
                    "pattern".to_string(),
                    toml::Value::String(p.pattern.clone()),
                );
                toml::Value::Table(table)
            })
            .collect();

        if !patterns.is_empty() {
            sec_table.insert(
                "custom_leak_patterns".to_string(),
                toml::Value::Array(patterns),
            );
        } else {
            sec_table.remove("custom_leak_patterns");
        }
    }
}

pub(super) fn update_security_config_toml(
    path: &Path,
    incoming: &SecurityConfig,
) -> Result<bool, String> {
    update_config_toml(path, |doc| {
        let current_host =
            gateway_host_from_document(doc).unwrap_or_else(|| "127.0.0.1".to_string());
        let new_host = if incoming.network_access.matches_bind_address(&current_host) {
            current_host.clone()
        } else {
            incoming.network_access.to_bind_address().to_string()
        };
        let current_ssrf = ssrf_config_from_document(doc);
        let current_shell = shell_security_from_document(doc);
        let current_custom_pii_rules = custom_pii_rules_from_document(doc);
        let current_secrets = secrets_protection_from_document(doc);
        let current_sandbox = super::rate_limit::sandbox_rate_limit_from_document(doc);
        let shell_security = &incoming.shell_security;
        let custom_pii_rules = &incoming.custom_pii_rules;
        let secrets = &incoming.secrets_protection;
        let sandbox = &incoming.sandbox_rate_limit;

        let host_changed = current_host != new_host;
        let needs_restart = current_ssrf
            != (
                incoming.ssrf_enabled,
                incoming.ssrf_allow_private_network,
                incoming.ssrf_max_redirects,
                incoming.ssrf_allowed_hosts.clone(),
                incoming.ssrf_blocked_hosts.clone(),
            )
            || current_shell != *shell_security
            || current_secrets != *secrets
            || current_sandbox != *sandbox
            || current_custom_pii_rules.as_slice() != incoming.custom_pii_rules.as_slice()
            || host_changed;

        super::rate_limit::apply_sandbox_rate_limit_to_document(doc, sandbox)?;
        apply_gateway_host_to_document(doc, &new_host);
        apply_ssrf_config_to_document(doc, incoming);
        apply_shell_security_to_document(doc, shell_security);
        apply_custom_pii_rules_to_document(doc, custom_pii_rules);
        apply_secrets_protection_to_document(doc, secrets);
        Ok(needs_restart)
    })
}

#[cfg(test)]
mod persistence_tests {
    use super::*;
    use crate::gateway::handlers::security_config::rate_limit::apply_sandbox_rate_limit_to_document;
    use crate::gateway::handlers::security_config::rate_limit::SandboxRateLimitConfigSchema;

    fn write_ssrf_config_to_toml(path: &Path, config: &SecurityConfig) -> Result<(), String> {
        update_config_toml(path, |doc| {
            apply_ssrf_config_to_document(doc, config);
            Ok(())
        })
    }

    fn settings() -> SecurityConfig {
        serde_json::from_value(serde_json::json!({})).unwrap()
    }

    /// The canonical config lock is the same lock the config save uses, so a
    /// security update cannot interleave with a concurrent save and lose it.
    #[test]
    fn security_update_waits_for_canonical_lock_and_preserves_other_sections() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[search]\nmarker = 'old'\n").unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker = crate::utils::atomic_io::with_file_lock(&path.with_extension("lock"), |_| {
            let target = path.clone();
            let worker = std::thread::spawn(move || {
                started_tx.send(()).unwrap();
                done_tx
                    .send(write_ssrf_config_to_toml(&target, &settings()))
                    .unwrap();
            });
            started_rx.recv().unwrap();
            assert!(
                matches!(
                    done_rx.recv_timeout(std::time::Duration::from_millis(100)),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ),
                "the update must wait for the canonical config lock"
            );
            crate::utils::atomic_io::write_atomic(
                &path,
                b"[search]\nmarker = 'confirmed'\n[ssrf]\nstrip_auth_on_cross_origin = false\n[security.ssrf]\nenabled = false\n[sandbox]\nunmanaged = true\n",
            )?;
            Ok(worker)
        })
        .unwrap();
        done_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap()
            .unwrap();
        worker.join().unwrap();
        let doc: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
        assert_eq!(doc["search"]["marker"].as_str(), Some("confirmed"));
        assert_eq!(
            doc["ssrf"]["strip_auth_on_cross_origin"].as_bool(),
            Some(false)
        );
        assert!(doc["security"].get("ssrf").is_none());
        assert_eq!(doc["sandbox"]["unmanaged"].as_bool(), Some(true));
    }

    /// The config holds credentials and the panel-unmanaged flags, so it is
    /// replaced (not truncated in place) and stays owner-only.
    #[cfg(unix)]
    #[test]
    fn security_update_atomically_replaces_config_with_owner_only_permissions() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[search]\nmarker = 'keep'\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let old_file = std::fs::File::open(&path).unwrap();
        let old_inode = old_file.metadata().unwrap().ino();
        write_ssrf_config_to_toml(&path, &settings()).unwrap();
        let metadata = std::fs::metadata(&path).unwrap();
        assert_ne!(
            old_inode,
            metadata.ino(),
            "must replace, not truncate in place"
        );
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        assert!(!std::fs::read_dir(dir.path()).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".aleph_atomic_")
        }));
    }

    /// A rejected update must not leave a half-written config behind.
    #[test]
    fn invalid_security_update_does_not_partially_commit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "[search]\nmarker = 'keep'\n";
        std::fs::write(&path, original).unwrap();
        let mut config: SandboxRateLimitConfigSchema =
            serde_json::from_value(serde_json::json!({})).unwrap();
        config.read.window_secs = u64::MAX;
        assert!(
            update_config_toml(&path, |doc| apply_sandbox_rate_limit_to_document(
                doc, &config
            ))
            .is_err(),
            "a window that does not fit a TOML integer must be rejected"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        std::fs::write(&path, "[broken").unwrap();
        assert!(write_ssrf_config_to_toml(&path, &settings()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[broken");
        std::fs::remove_file(&path).unwrap();
        assert!(write_ssrf_config_to_toml(&path, &settings()).is_err());
        assert!(!path.exists());
    }
}
