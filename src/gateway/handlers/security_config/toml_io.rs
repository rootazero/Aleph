//! TOML I/O helpers for security configuration.

use std::{io, path::Path};

use super::{
    BuiltinPii, BuiltinPiiPatch, CustomLeakPattern, CustomPiiRule, CustomPiiSeverity,
    CustomRiskPattern, PiiAction, SecretsProtectionConfig, SecurityConfig, ShellSecurityConfig,
    VirtualKeyEntry,
};
use crate::config::types::privacy::PrivacyConfig;

#[derive(Debug)]
pub(super) enum SecurityWriteError {
    Conflict,
    Storage(io::Error),
}

impl From<io::Error> for SecurityWriteError {
    fn from(error: io::Error) -> Self {
        Self::Storage(error)
    }
}

pub(super) fn read_snapshot(path: &Path) -> io::Result<toml::Table> {
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(toml::Table::new()),
        Err(error) => return Err(error),
    };
    contents
        .parse()
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

/// Read, edit and atomically replace the canonical config under its shared lock.
/// The edit may fail without committing any of its changes.
pub(super) fn edit_snapshot<T>(
    path: &Path,
    edit: impl FnOnce(&mut toml::Table) -> Result<T, SecurityWriteError>,
) -> Result<T, SecurityWriteError> {
    let locked = || -> Result<T, SecurityWriteError> {
        let mut doc = read_snapshot(path)?;
        let result = edit(&mut doc)?;
        let contents = toml::to_string_pretty(&doc).map_err(io::Error::other)?;
        crate::utils::atomic_io::write_atomic(path, contents.as_bytes())?;
        Ok(result)
    };
    crate::utils::atomic_io::with_file_lock(&path.with_extension("lock"), |_| Ok(locked()))?
}

pub(super) fn table_mut<'a>(
    doc: &'a mut toml::Table,
    key: &str,
) -> io::Result<&'a mut toml::Table> {
    doc.entry(key.to_string())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Expected a {key} table"),
            )
        })
}

pub(super) fn read_gateway_host(doc: &toml::Table) -> String {
    doc.get("gateway")
        .and_then(toml::Value::as_table)
        .and_then(|gateway| gateway.get("host"))
        .and_then(toml::Value::as_str)
        .unwrap_or("127.0.0.1")
        .to_string()
}

pub(super) fn write_gateway_host(doc: &mut toml::Table, host: &str) -> io::Result<()> {
    table_mut(doc, "gateway")?.insert("host".to_string(), toml::Value::String(host.to_string()));
    Ok(())
}

/// Read SSRF settings from the canonical top-level `[ssrf]` section
/// (`crate::security::ssrf::SsrfPolicy`) — the same section the runtime
/// consumes when building the `WebFetch` SSRF guard.
///
/// Returns `(enabled, allow_private_network, max_redirects, allowed_hosts,
/// blocked_hosts)`.
pub(super) fn read_ssrf_config(table: &toml::Table) -> (bool, bool, u8, Vec<String>, Vec<String>) {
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

/// Read shell security settings from the canonical flat `[security]` section
/// (`crate::config::types::ShellSecurityConfig`) — the same section consumed
/// by `SecurityKernel::from_config` at boot.
pub(super) fn read_shell_security(doc: &toml::Table) -> ShellSecurityConfig {
    let Some(shell) = doc.get("security").and_then(toml::Value::as_table) else {
        return ShellSecurityConfig::default();
    };
    let enable = shell
        .get("enable_custom_patterns")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let blocked = shell
        .get("custom_blocked")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| {
                    v.as_table().map(|t| CustomRiskPattern {
                        pattern: t
                            .get("pattern")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        reason: t.get("reason").and_then(|v| v.as_str()).map(String::from),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let danger = shell
        .get("custom_danger")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| {
                    v.as_table().map(|t| CustomRiskPattern {
                        pattern: t
                            .get("pattern")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        reason: t.get("reason").and_then(|v| v.as_str()).map(String::from),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    ShellSecurityConfig {
        enable_custom_patterns: enable,
        custom_blocked: blocked,
        custom_danger: danger,
    }
}

/// Read custom PII rules from [[`privacy.custom_rules`]] entries.
pub(super) fn read_custom_pii_rules(doc: &toml::Table) -> Vec<CustomPiiRule> {
    let Some(rules) = doc
        .get("privacy")
        .and_then(toml::Value::as_table)
        .and_then(|privacy| privacy.get("custom_rules"))
        .and_then(toml::Value::as_array)
    else {
        return Vec::new();
    };
    rules
        .iter()
        .filter_map(|v| {
            v.as_table().map(|t| CustomPiiRule {
                name: t
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                pattern: t
                    .get("pattern")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                placeholder: t
                    .get("placeholder")
                    .and_then(|v| v.as_str())
                    .unwrap_or("[CUSTOM_PII]")
                    .to_string(),
                severity: t
                    .get("severity")
                    .and_then(|v| v.as_str())
                    .map(|s| match s {
                        "low" => CustomPiiSeverity::Low,
                        "medium" => CustomPiiSeverity::Medium,
                        "high" => CustomPiiSeverity::High,
                        "critical" => CustomPiiSeverity::Critical,
                        _ => CustomPiiSeverity::Medium,
                    })
                    .unwrap_or_default(),
                action: t
                    .get("action")
                    .and_then(|v| v.as_str())
                    .map(|s| match s {
                        "block" => PiiAction::Block,
                        "warn" => PiiAction::Warn,
                        "off" => PiiAction::Off,
                        _ => PiiAction::Block,
                    })
                    .unwrap_or_default(),
            })
        })
        .collect()
}

pub(super) fn read_builtin_pii(doc: &toml::Table) -> BuiltinPii {
    let defaults = PrivacyConfig::default();
    let privacy = doc.get("privacy").and_then(toml::Value::as_table);
    let action = |key, default| match privacy
        .and_then(|table| table.get(key))
        .and_then(toml::Value::as_str)
    {
        Some("off") => PiiAction::Off,
        Some("warn") => PiiAction::Warn,
        Some("block") => PiiAction::Block,
        _ => default,
    };
    BuiltinPii {
        enabled: privacy
            .and_then(|table| table.get("pii_filtering"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(defaults.pii_filtering),
        email: action("email", defaults.email),
        phone: action("phone", defaults.phone),
        id_card: action("id_card", defaults.id_card),
        bank_card: action("bank_card", defaults.bank_card),
    }
}

pub(super) fn write_builtin_pii(
    doc: &mut toml::Table,
    current: &BuiltinPii,
    patch: BuiltinPiiPatch,
) -> io::Result<()> {
    let privacy = table_mut(doc, "privacy")?;
    if let Some(enabled) = patch.enabled {
        privacy.insert("pii_filtering".to_string(), toml::Value::Boolean(enabled));
    }
    for (key, mut action, enabled) in [
        ("email", current.email.clone(), patch.email),
        ("phone", current.phone.clone(), patch.phone),
        ("id_card", current.id_card.clone(), patch.id_card),
        ("bank_card", current.bank_card.clone(), patch.bank_card),
    ] {
        if let Some(enabled) = enabled {
            action.set_detection_enabled(enabled);
            let value = toml::Value::try_from(action).map_err(io::Error::other)?;
            privacy.insert(key.to_string(), value);
        }
    }
    Ok(())
}

/// Read secret protection from [`secrets_config`] section.
pub(super) fn read_secrets_protection(doc: &toml::Table) -> SecretsProtectionConfig {
    let Some(secrets) = doc.get("secrets_config").and_then(toml::Value::as_table) else {
        return SecretsProtectionConfig::default();
    };
    let virtual_keys = secrets
        .get("virtual_keys")
        .and_then(|v| v.as_table())
        .map(|t| {
            t.iter()
                .map(|(alias, secret_name)| VirtualKeyEntry {
                    alias: alias.clone(),
                    secret_name: secret_name.as_str().unwrap_or("").to_string(),
                })
                .collect()
        })
        .unwrap_or_default();

    let leak_patterns = secrets
        .get("custom_leak_patterns")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| {
                    v.as_table().map(|t| CustomLeakPattern {
                        name: t
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        pattern: t
                            .get("pattern")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    SecretsProtectionConfig {
        virtual_keys,
        custom_leak_patterns: leak_patterns,
    }
}

/// Write canonical SSRF leaves, migrating only the corresponding legacy leaves.
pub(super) fn write_ssrf_config(doc: &mut toml::Table, config: &SecurityConfig) -> io::Result<()> {
    if let Some(security) = doc.get_mut("security").and_then(toml::Value::as_table_mut) {
        if let Some(legacy) = security.get_mut("ssrf").and_then(toml::Value::as_table_mut) {
            for key in [
                "enabled",
                "allow_tool_private_network",
                "max_redirects",
                "allowed_hosts",
                "blocked_hosts",
            ] {
                legacy.remove(key);
            }
            if legacy.is_empty() {
                security.remove("ssrf");
            }
        }
    }
    let ssrf_table = table_mut(doc, "ssrf")?;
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
    Ok(())
}

/// Write the shell security leaves in the canonical flat section.
pub(super) fn write_shell_security(
    doc: &mut toml::Table,
    shell_security: &ShellSecurityConfig,
) -> io::Result<()> {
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

    let sec_table = table_mut(doc, "security")?;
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
    Ok(())
}

/// Write custom PII rules to [[`privacy.custom_rules`]] section.
pub(super) fn write_custom_pii_rules(
    doc: &mut toml::Table,
    rules: &[CustomPiiRule],
) -> io::Result<()> {
    let priv_table = table_mut(doc, "privacy")?;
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
    Ok(())
}

/// Write secret protection to [`secrets_config`] section.
pub(super) fn write_secrets_protection(
    doc: &mut toml::Table,
    secrets: &SecretsProtectionConfig,
) -> io::Result<()> {
    let sec_table = table_mut(doc, "secrets_config")?;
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
    Ok(())
}

#[cfg(test)]
mod persistence_tests {
    use super::super::rate_limit::write_sandbox_rate_limit;
    use super::*;
    use crate::sandbox::config::SandboxRateLimitConfigSchema;

    fn save_ssrf(path: &Path) -> Result<(), SecurityWriteError> {
        let config = serde_json::from_value(serde_json::json!({})).unwrap();
        edit_snapshot(path, |doc| {
            write_ssrf_config(doc, &config).map_err(Into::into)
        })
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
                    .send(save_ssrf(&target))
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
        save_ssrf(&path).unwrap();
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
            edit_snapshot(&path, |doc| write_sandbox_rate_limit(doc, &config)
                .map_err(Into::into))
            .is_err(),
            "a window that does not fit a TOML integer must be rejected"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        std::fs::write(&path, "[broken").unwrap();
        assert!(save_ssrf(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[broken");
        std::fs::remove_file(&path).unwrap();
        assert!(save_ssrf(&path).is_err());
        assert!(!path.exists());
    }
}
