//! TOML codec for sandbox rate limits.

use std::io;

use super::toml_io::table_mut;
use crate::sandbox::config::SandboxRateLimitConfigSchema;

pub(super) fn read_sandbox_rate_limit(doc: &toml::Table) -> SandboxRateLimitConfigSchema {
    doc.get("sandbox")
        .and_then(toml::Value::as_table)
        .and_then(|sandbox| sandbox.get("rate_limit"))
        .cloned()
        .and_then(|value| value.try_into().ok())
        .unwrap_or_default()
}

pub(super) fn write_sandbox_rate_limit(
    doc: &mut toml::Table,
    config: &SandboxRateLimitConfigSchema,
) -> io::Result<()> {
    let rate_limit = table_mut(table_mut(doc, "sandbox")?, "rate_limit")?;
    rate_limit.insert("enabled".to_string(), toml::Value::Boolean(config.enabled));
    // The sandbox limiter has no client-IP concept.
    rate_limit.remove("exempt_loopback");

    for (key, window) in [
        ("read", &config.read),
        ("write", &config.write),
        ("dangerous", &config.dangerous),
        ("admin", &config.admin),
    ] {
        let window_secs = i64::try_from(window.window_secs).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "window_secs {} exceeds TOML integer range",
                    window.window_secs
                ),
            )
        })?;
        let saved = table_mut(rate_limit, key)?;
        saved.insert(
            "max_requests".to_string(),
            toml::Value::Integer(i64::from(window.max_requests)),
        );
        saved.insert("window_secs".to_string(), toml::Value::Integer(window_secs));
        saved.insert(
            "burst_allow".to_string(),
            toml::Value::Integer(i64::from(window.burst_allow)),
        );
    }
    Ok(())
}
