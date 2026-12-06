//! Rate limit configuration types and TOML I/O.

use crate::config::patcher::ConfigPatcher;
// Re-export canonical schema types from the sandbox config module.
pub use crate::sandbox::config::{SandboxRateLimitConfigSchema, WindowConfigSchema};

/// Read sandbox rate limit config from [`sandbox.rate_limit`] in config TOML.
pub(super) fn sandbox_rate_limit_from_document(
    table: &toml::Table,
) -> SandboxRateLimitConfigSchema {
    fn get_bool(table: &toml::Table, key: &str, default: bool) -> bool {
        table
            .get(key)
            .and_then(toml::Value::as_bool)
            .unwrap_or(default)
    }
    fn get_u32(table: &toml::Table, key: &str, default: u32) -> u32 {
        table
            .get(key)
            .and_then(toml::Value::as_integer)
            .map_or(default, |value| value as u32)
    }
    fn get_u64(table: &toml::Table, key: &str, default: u64) -> u64 {
        table
            .get(key)
            .and_then(toml::Value::as_integer)
            .map_or(default, |value| value as u64)
    }
    fn get_window(table: &toml::Table, key: &str) -> WindowConfigSchema {
        table
            .get(key)
            .and_then(toml::Value::as_table)
            .map(|window| WindowConfigSchema {
                max_requests: get_u32(window, "max_requests", 60),
                window_secs: get_u64(window, "window_secs", 60),
                burst_allow: get_u32(window, "burst_allow", 20),
            })
            .unwrap_or_default()
    }

    let Some(rate_limit) = table
        .get("sandbox")
        .and_then(toml::Value::as_table)
        .and_then(|sandbox| sandbox.get("rate_limit"))
        .and_then(toml::Value::as_table)
    else {
        return SandboxRateLimitConfigSchema::default();
    };
    SandboxRateLimitConfigSchema {
        enabled: get_bool(rate_limit, "enabled", true),
        read: get_window(rate_limit, "read"),
        write: get_window(rate_limit, "write"),
        dangerous: get_window(rate_limit, "dangerous"),
        admin: get_window(rate_limit, "admin"),
    }
}

pub(super) fn read_sandbox_rate_limit_from_toml(
    patcher: &ConfigPatcher,
) -> SandboxRateLimitConfigSchema {
    std::fs::read_to_string(patcher.config_path())
        .ok()
        .and_then(|contents| contents.parse::<toml::Table>().ok())
        .as_ref()
        .map(sandbox_rate_limit_from_document)
        .unwrap_or_default()
}

/// Apply sandbox rate limit config to [`sandbox.rate_limit`] in a TOML document.
pub(super) fn apply_sandbox_rate_limit_to_document(
    doc: &mut toml::Table,
    config: &SandboxRateLimitConfigSchema,
) -> Result<(), String> {
    let sandbox = doc
        .entry("sandbox".to_string())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));

    if let toml::Value::Table(sb_table) = sandbox {
        let rate_limit = sb_table
            .entry("rate_limit".to_string())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));

        if let toml::Value::Table(rl_table) = rate_limit {
            rl_table.insert("enabled".to_string(), toml::Value::Boolean(config.enabled));
            // exempt_loopback was a no-op control (the sandbox limiter has no
            // client-IP concept); strip any stale value left by older versions.
            rl_table.remove("exempt_loopback");

            for (key, window) in [
                ("read", &config.read),
                ("write", &config.write),
                ("dangerous", &config.dangerous),
                ("admin", &config.admin),
            ] {
                let window_secs_i64 = i64::try_from(window.window_secs).map_err(|_| {
                    format!(
                        "window_secs {} exceeds TOML integer range",
                        window.window_secs
                    )
                })?;

                let mut w = toml::Table::new();
                w.insert(
                    "max_requests".to_string(),
                    toml::Value::Integer(i64::from(window.max_requests)),
                );
                w.insert(
                    "window_secs".to_string(),
                    toml::Value::Integer(window_secs_i64),
                );
                w.insert(
                    "burst_allow".to_string(),
                    toml::Value::Integer(i64::from(window.burst_allow)),
                );
                rl_table.insert(key.to_string(), toml::Value::Table(w));
            }
        }
    }

    Ok(())
}
