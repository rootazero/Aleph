//! Security Configuration Handlers
//!
//! RPC handlers for managing security settings:
//! - `security_config.get`: Get current security configuration
//! - `security_config.update`: Update security configuration
//!
//! Device list/revoke and the auth flags died with the LAN-trust revert;
//! what remains is network-access scope (bind address), SSRF, shell
//! security, custom PII rules, secret protection, and sandbox rate limits.
//!
//! All modifications are persisted and broadcast as events.

use crate::config::patcher::ConfigPatcher;
use crate::gateway::event_bus::{ConfigChangedEvent, GatewayEvent, GatewayEventBus};
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use crate::sync_primitives::Arc;
use serde::{Deserialize, Serialize};

mod rate_limit;
mod toml_io;

/// Write gateway.host to the config TOML file on disk.

/// Network access scope for gateway binding
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NetworkAccess {
    /// Localhost only (127.0.0.1) — most secure
    Localhost,
    /// All network interfaces (0.0.0.0) — accessible from any network
    AllNetworks,
}

impl NetworkAccess {
    #[must_use]
    pub const fn to_bind_address(&self) -> &str {
        match self {
            Self::Localhost => "127.0.0.1",
            Self::AllNetworks => "0.0.0.0",
        }
    }

    #[must_use]
    pub fn from_bind_address(addr: &str) -> Self {
        if addr == "0.0.0.0" || addr == "::" {
            Self::AllNetworks
        } else {
            Self::Localhost
        }
    }

    /// Returns true if `addr` already maps to this variant, meaning no mode
    /// change has occurred and the original address should be preserved.
    #[must_use]
    pub fn matches_bind_address(&self, addr: &str) -> bool {
        Self::from_bind_address(addr) == *self
    }
}

// Shell Security Configuration
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ShellSecurityConfig {
    #[serde(default)]
    pub enable_custom_patterns: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_blocked: Vec<CustomRiskPattern>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_danger: Vec<CustomRiskPattern>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomRiskPattern {
    pub pattern: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

// Custom PII Rule
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomPiiRule {
    pub name: String,
    pub pattern: String,
    #[serde(default = "default_custom_pii_placeholder")]
    pub placeholder: String,
    #[serde(default)]
    pub severity: CustomPiiSeverity,
    #[serde(default)]
    pub action: PiiAction,
}

fn default_custom_pii_placeholder() -> String {
    "[CUSTOM_PII]".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CustomPiiSeverity {
    #[default]
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PiiAction {
    #[default]
    Block,
    Warn,
    Off,
}

// Secret Protection
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct SecretsProtectionConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub virtual_keys: Vec<VirtualKeyEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_leak_patterns: Vec<CustomLeakPattern>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VirtualKeyEntry {
    pub alias: String,
    pub secret_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomLeakPattern {
    pub name: String,
    pub pattern: String,
}

/// Security configuration structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityConfig {
    /// Network access scope (localhost or lan)
    #[serde(default = "default_network_access")]
    pub network_access: NetworkAccess,
    // SSRF outbound protection
    #[serde(default = "default_true_ssrf")]
    pub ssrf_enabled: bool,
    /// Allow outbound requests to private/internal IP ranges. Maps to the
    /// canonical `[ssrf].allow_private_network`. Loopback and cloud-metadata
    /// endpoints remain blocked regardless.
    #[serde(default)]
    pub ssrf_allow_private_network: bool,
    #[serde(default = "default_max_redirects")]
    pub ssrf_max_redirects: u8,
    #[serde(default)]
    pub ssrf_allowed_hosts: Vec<String>,
    #[serde(default)]
    pub ssrf_blocked_hosts: Vec<String>,
    // Shell Security
    #[serde(default)]
    pub shell_security: ShellSecurityConfig,
    // Custom PII Rules
    #[serde(default)]
    pub custom_pii_rules: Vec<CustomPiiRule>,
    // Secret Protection
    #[serde(default)]
    pub secrets_protection: SecretsProtectionConfig,
    // Sandbox Rate Limit
    #[serde(default)]
    pub sandbox_rate_limit: rate_limit::SandboxRateLimitConfigSchema,
}

const fn default_network_access() -> NetworkAccess {
    NetworkAccess::Localhost
}

const fn default_true_ssrf() -> bool {
    true
}
const fn default_max_redirects() -> u8 {
    5
}

/// Handle `security_config.get` request
pub async fn handle_get(
    request: JsonRpcRequest,
    config_patcher: Arc<ConfigPatcher>,
) -> JsonRpcResponse {
    // Read gateway.host from config file to determine network access scope
    let host = toml_io::read_gateway_host_from_config(&config_patcher);

    let (ssrf_enabled, ssrf_allow_private, ssrf_max_redirects, ssrf_allowed, ssrf_blocked) =
        toml_io::read_ssrf_config_from_toml(&config_patcher);

    let shell_security = toml_io::read_shell_security_from_toml(&config_patcher);
    let custom_pii_rules = toml_io::read_custom_pii_rules_from_toml(&config_patcher);
    let secrets_protection = toml_io::read_secrets_protection_from_toml(&config_patcher);
    let sandbox_rate_limit = rate_limit::read_sandbox_rate_limit_from_toml(&config_patcher);

    let security_config = SecurityConfig {
        network_access: NetworkAccess::from_bind_address(&host),
        ssrf_enabled,
        ssrf_allow_private_network: ssrf_allow_private,
        ssrf_max_redirects,
        ssrf_allowed_hosts: ssrf_allowed,
        ssrf_blocked_hosts: ssrf_blocked,
        shell_security,
        custom_pii_rules,
        secrets_protection,
        sandbox_rate_limit,
    };

    let result = serde_json::to_value(&security_config).unwrap_or_else(|_| serde_json::json!({}));

    JsonRpcResponse::success(request.id, result)
}

/// Compile every user-supplied custom regex against the *same* bounded-regex
/// engine the runtime uses (`safe_regex::bounded_builder`). A pattern that
/// parses in the panel's JS `RegExp` but not in Rust's `regex` (lookaround,
/// backreferences, or one exceeding the size cap) would otherwise persist and
/// then silently fail to compile later — the custom PII rule gets skipped
/// (`pii::rules::build_rules`), the *whole* advisory shell layer is disabled
/// (`SecurityKernel::from_config`), or the leak pattern is dropped
/// (`SecretLeakDetector::with_custom_patterns`) — leaving the user believing a
/// security rule is active when it never runs. Reject it at save time instead.
///
/// Returns every offending pattern (not just the first) so they can be fixed in
/// one pass. Empty patterns are ignored to match the runtime, which skips them.
fn validate_custom_patterns(config: &SecurityConfig) -> Result<(), Vec<String>> {
    let shell = &config.shell_security;
    let mut candidates: Vec<(&str, &str, &str)> = Vec::new();
    for p in &shell.custom_blocked {
        let label = p.reason.as_deref().unwrap_or(p.pattern.as_str());
        candidates.push(("blocked command pattern", label, p.pattern.as_str()));
    }
    for p in &shell.custom_danger {
        let label = p.reason.as_deref().unwrap_or(p.pattern.as_str());
        candidates.push(("danger command pattern", label, p.pattern.as_str()));
    }
    for r in &config.custom_pii_rules {
        candidates.push(("custom PII rule", r.name.as_str(), r.pattern.as_str()));
    }
    for p in &config.secrets_protection.custom_leak_patterns {
        candidates.push(("secret leak pattern", p.name.as_str(), p.pattern.as_str()));
    }

    let mut errors = Vec::new();
    for (kind, label, pattern) in candidates {
        if pattern.is_empty() {
            continue;
        }
        if let Err(e) = crate::security::safe_regex::bounded_builder(pattern).build() {
            errors.push(format!("{kind} \"{label}\": {e}"));
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Handle `security_config.update` request
pub async fn handle_update(
    request: JsonRpcRequest,
    config_patcher: Arc<ConfigPatcher>,
    event_bus: Arc<GatewayEventBus>,
) -> JsonRpcResponse {
    // Parse params
    let params = match request.params {
        Some(p) => p,
        None => return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Missing params"),
    };

    let security_config: SecurityConfig = match serde_json::from_value(params) {
        Ok(c) => c,
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("Invalid security config: {e}"),
            );
        }
    };

    // Reject any custom regex that would silently fail to compile at runtime,
    // rather than persist a rule the user believes is active. This is the
    // authoritative gate (a scripted client bypasses the panel entirely).
    if let Err(invalid) = validate_custom_patterns(&security_config) {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!("Invalid regex pattern(s): {}", invalid.join("; ")),
        );
    }

    // Read, compare and edit the same TOML document under the canonical lock.
    // Any validation or serialization failure leaves the original file intact.
    let needs_restart = match toml_io::update_security_config_toml(
        config_patcher.config_path(),
        &security_config,
    ) {
        Ok(needs_restart) => needs_restart,
        Err(error) => {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to save security config: {error}"),
            );
        }
    };

    // Broadcast event
    let event = GatewayEvent::ConfigChanged(ConfigChangedEvent {
        section: Some("security".to_string()),
        value: serde_json::json!({
            "action": "updated",
            "needs_restart": needs_restart,
        }),
        timestamp: chrono::Utc::now().timestamp_millis(),
    });
    let _ = event_bus.publish_gateway_event(&event);

    JsonRpcResponse::success(
        request.id,
        serde_json::json!({
            "success": true,
            "needs_restart": needs_restart,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_from(json: serde_json::Value) -> SecurityConfig {
        serde_json::from_value(json).expect("valid SecurityConfig json")
    }

    #[test]
    fn pii_only_changes_require_restart_until_saved_again() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        std::fs::write(&path, "").unwrap();
        let mut config = cfg_from(serde_json::json!({}));
        toml_io::update_security_config_toml(&path, &config).unwrap();
        config.custom_pii_rules.push(CustomPiiRule {
            name: "ticket".to_string(),
            pattern: "TICKET-[0-9]+".to_string(),
            placeholder: "[TICKET]".to_string(),
            severity: CustomPiiSeverity::Medium,
            action: PiiAction::Warn,
        });
        assert!(toml_io::update_security_config_toml(&path, &config).unwrap());
        assert!(!toml_io::update_security_config_toml(&path, &config).unwrap());
    }

    #[tokio::test]
    async fn update_preserves_bind_address_until_network_mode_changes() {
        use crate::config::{backup::ConfigBackup, Config};
        use crate::utils::paths::AlephHomeEnvGuard;

        let home = tempfile::tempdir().unwrap();
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
        let config_path = Config::effective_path();
        std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let patcher = Arc::new(ConfigPatcher::new(
            Arc::new(tokio::sync::RwLock::new(Config::default())),
            config_path.clone(),
            ConfigBackup::new(home.path().join("backups"), 1),
        ));
        let event_bus = Arc::new(GatewayEventBus::new());

        for host in ["192.168.1.20", "::", "::1", "127.0.0.1", "0.0.0.0"] {
            std::fs::write(&config_path, format!("[gateway]\nhost = \"{host}\"\n")).unwrap();
            let response = handle_get(
                JsonRpcRequest::new("security_config.get", None, None),
                patcher.clone(),
            )
            .await;
            let mut params = response.result.unwrap();
            params["ssrf_max_redirects"] = serde_json::json!(6);

            for expected_restart in [true, false] {
                let response = handle_update(
                    JsonRpcRequest::new("security_config.update", Some(params.clone()), None),
                    patcher.clone(),
                    event_bus.clone(),
                )
                .await;
                assert!(response.is_success(), "{response:?}");
                assert_eq!(response.result.unwrap()["needs_restart"], expected_restart);
                let saved: toml::Table = std::fs::read_to_string(&config_path)
                    .unwrap()
                    .parse()
                    .unwrap();
                assert_eq!(saved["gateway"]["host"].as_str(), Some(host));
                assert_eq!(saved["ssrf"]["max_redirects"].as_integer(), Some(6));
            }

            let switched_mode = match NetworkAccess::from_bind_address(host) {
                NetworkAccess::Localhost => NetworkAccess::AllNetworks,
                NetworkAccess::AllNetworks => NetworkAccess::Localhost,
            };
            params["network_access"] = serde_json::to_value(&switched_mode).unwrap();
            let response = handle_update(
                JsonRpcRequest::new("security_config.update", Some(params), None),
                patcher.clone(),
                event_bus.clone(),
            )
            .await;
            assert!(response.is_success(), "{response:?}");
            assert_eq!(response.result.unwrap()["needs_restart"], true);
            let saved: toml::Table = std::fs::read_to_string(&config_path)
                .unwrap()
                .parse()
                .unwrap();
            assert_eq!(
                saved["gateway"]["host"].as_str(),
                Some(switched_mode.to_bind_address())
            );
        }
    }

    #[tokio::test]
    async fn update_is_atomic_and_uses_the_patcher_path() {
        use crate::config::{backup::ConfigBackup, Config};
        use crate::utils::paths::AlephHomeEnvGuard;

        let home = tempfile::tempdir().unwrap();
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
        let effective_path = Config::effective_path();
        std::fs::create_dir_all(effective_path.parent().unwrap()).unwrap();
        std::fs::write(&effective_path, "[search]\nmarker = 'untouched'\n").unwrap();

        let config_path = home.path().join("custom").join("security.toml");
        std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let original = "[gateway]\nhost = '127.0.0.1'\n[search]\nmarker = 'keep'\n[ssrf]\nstrip_auth_on_cross_origin = false\n[sandbox]\nunmanaged = true\n";
        std::fs::write(&config_path, original).unwrap();
        let patcher = Arc::new(ConfigPatcher::new(
            Arc::new(tokio::sync::RwLock::new(Config::default())),
            config_path.clone(),
            ConfigBackup::new(home.path().join("backups"), 1),
        ));
        let event_bus = Arc::new(GatewayEventBus::new());
        let mut events = event_bus.subscribe();
        let current = handle_get(
            JsonRpcRequest::new("security_config.get", None, None),
            patcher.clone(),
        )
        .await
        .result
        .unwrap();
        let mut params = current;
        params["network_access"] = serde_json::to_value(NetworkAccess::AllNetworks).unwrap();
        params["ssrf_enabled"] = serde_json::json!(false);
        params["shell_security"]["enable_custom_patterns"] = serde_json::json!(true);
        params["custom_pii_rules"] = serde_json::json!([{
            "name": "ticket", "pattern": "TICKET-[0-9]+",
            "placeholder": "[TICKET]", "severity": "medium", "action": "warn"
        }]);
        params["secrets_protection"]["custom_leak_patterns"] = serde_json::json!([{
            "name": "internal", "pattern": "internal-[a-z]+"
        }]);
        params["sandbox_rate_limit"]["read"]["window_secs"] = serde_json::json!(u64::MAX);

        let rejected = handle_update(
            JsonRpcRequest::new("security_config.update", Some(params.clone()), None),
            patcher.clone(),
            event_bus.clone(),
        )
        .await;
        assert!(rejected.is_error(), "{rejected:?}");
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), original);
        assert_eq!(
            std::fs::read_to_string(&effective_path).unwrap(),
            "[search]\nmarker = 'untouched'\n"
        );
        assert!(
            events.try_recv().is_err(),
            "a rejected snapshot must not emit an event"
        );

        params["sandbox_rate_limit"]["read"]["window_secs"] = serde_json::json!(60);
        for expected_restart in [true, false] {
            let saved = handle_update(
                JsonRpcRequest::new("security_config.update", Some(params.clone()), None),
                patcher.clone(),
                event_bus.clone(),
            )
            .await;
            assert!(saved.is_success(), "{saved:?}");
            assert_eq!(saved.result.unwrap()["needs_restart"], expected_restart);
        }
        let document: toml::Table = std::fs::read_to_string(&config_path)
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(document["search"]["marker"].as_str(), Some("keep"));
        assert_eq!(document["sandbox"]["unmanaged"].as_bool(), Some(true));
        assert_eq!(
            document["ssrf"]["strip_auth_on_cross_origin"].as_bool(),
            Some(false)
        );
        assert_eq!(document["gateway"]["host"].as_str(), Some("0.0.0.0"));
        assert_eq!(document["ssrf"]["enabled"].as_bool(), Some(false));
        assert_eq!(
            document["security"]["enable_custom_patterns"].as_bool(),
            Some(true)
        );
        assert_eq!(
            std::fs::read_to_string(&effective_path).unwrap(),
            "[search]\nmarker = 'untouched'\n"
        );
    }

    #[test]
    fn accepts_valid_custom_patterns() {
        let cfg = cfg_from(serde_json::json!({
            "custom_pii_rules": [{"name": "tok", "pattern": r"IT-[A-Z0-9]{4}"}],
            "shell_security": {
                "enable_custom_patterns": true,
                "custom_blocked": [{"pattern": "^danger", "reason": "blocked"}],
            },
            "secrets_protection": {
                "custom_leak_patterns": [{"name": "k", "pattern": r"sk-\w+"}],
            },
        }));
        assert!(validate_custom_patterns(&cfg).is_ok());
    }

    #[test]
    fn rejects_every_invalid_pattern_across_surfaces() {
        let cfg = cfg_from(serde_json::json!({
            "custom_pii_rules": [{"name": "bad_pii", "pattern": "[unclosed"}],
            "shell_security": {
                "enable_custom_patterns": true,
                "custom_blocked": [{"pattern": "(unbalanced"}],
            },
            "secrets_protection": {
                "custom_leak_patterns": [{"name": "bad_leak", "pattern": "a{2,1}"}],
            },
        }));
        let errs = validate_custom_patterns(&cfg).expect_err("should reject");
        assert_eq!(errs.len(), 3, "one error per invalid pattern: {errs:?}");
    }

    #[test]
    fn empty_pattern_is_skipped_like_the_runtime() {
        let cfg = cfg_from(serde_json::json!({
            "custom_pii_rules": [{"name": "blank", "pattern": ""}],
        }));
        assert!(validate_custom_patterns(&cfg).is_ok());
    }
}
