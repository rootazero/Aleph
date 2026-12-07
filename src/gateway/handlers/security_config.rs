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
use crate::config::types::privacy::PiiAction;
use crate::gateway::event_bus::{ConfigChangedEvent, GatewayEvent, GatewayEventBus};
use crate::gateway::protocol::{
    JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS, REVISION_CONFLICT,
};
use crate::sandbox::config::SandboxRateLimitConfigSchema;
use crate::sync_primitives::Arc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use toml_io::SecurityWriteError;

mod rate_limit;
mod toml_io;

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
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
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

// Secret Protection
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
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
    pub sandbox_rate_limit: SandboxRateLimitConfigSchema,
}

impl SecurityConfig {
    fn ssrf_changed(&self, other: &Self) -> bool {
        self.ssrf_enabled != other.ssrf_enabled
            || self.ssrf_allow_private_network != other.ssrf_allow_private_network
            || self.ssrf_max_redirects != other.ssrf_max_redirects
            || self.ssrf_allowed_hosts != other.ssrf_allowed_hosts
            || self.ssrf_blocked_hosts != other.ssrf_blocked_hosts
    }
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

#[derive(Serialize)]
struct BuiltinPii {
    enabled: bool,
    email: PiiAction,
    phone: PiiAction,
    id_card: PiiAction,
    bank_card: PiiAction,
}

#[derive(Deserialize)]
struct BuiltinPiiPatch {
    enabled: Option<bool>,
    email: Option<bool>,
    phone: Option<bool>,
    id_card: Option<bool>,
    bank_card: Option<bool>,
}

#[derive(Deserialize)]
struct SecurityUpdate {
    #[serde(flatten)]
    config: SecurityConfig,
    expected_revision: Option<String>,
    builtin_pii: Option<BuiltinPiiPatch>,
}

struct SecuritySnapshot {
    host: String,
    config: SecurityConfig,
    builtin_pii: BuiltinPii,
}

impl SecuritySnapshot {
    fn from_document(doc: &toml::Table) -> Self {
        let host = toml_io::read_gateway_host(doc);
        let (
            ssrf_enabled,
            ssrf_allow_private_network,
            ssrf_max_redirects,
            ssrf_allowed_hosts,
            ssrf_blocked_hosts,
        ) = toml_io::read_ssrf_config(doc);
        let config = SecurityConfig {
            network_access: NetworkAccess::from_bind_address(&host),
            ssrf_enabled,
            ssrf_allow_private_network,
            ssrf_max_redirects,
            ssrf_allowed_hosts,
            ssrf_blocked_hosts,
            shell_security: toml_io::read_shell_security(doc),
            custom_pii_rules: toml_io::read_custom_pii_rules(doc),
            secrets_protection: toml_io::read_secrets_protection(doc),
            sandbox_rate_limit: rate_limit::read_sandbox_rate_limit(doc),
        };
        Self {
            host,
            config,
            builtin_pii: toml_io::read_builtin_pii(doc),
        }
    }

    fn revision(&self) -> std::io::Result<String> {
        let bytes = serde_json::to_vec(&(&self.host, &self.config, &self.builtin_pii))
            .map_err(std::io::Error::other)?;
        Ok(hex::encode(Sha256::digest(bytes)))
    }

    fn needs_restart(&self, saved: &Self) -> bool {
        self.host != saved.host
            || self.config.ssrf_changed(&saved.config)
            || self.config.shell_security != saved.config.shell_security
            || self.config.secrets_protection != saved.config.secrets_protection
            || self.config.sandbox_rate_limit != saved.config.sandbox_rate_limit
    }
}

#[derive(Serialize)]
struct SecurityReadback<'a> {
    #[serde(flatten)]
    config: &'a SecurityConfig,
    revision: String,
    builtin_pii: BuiltinPiiToggles,
}

#[derive(Serialize)]
struct BuiltinPiiToggles {
    enabled: bool,
    email: bool,
    phone: bool,
    id_card: bool,
    bank_card: bool,
}

impl From<&BuiltinPii> for BuiltinPiiToggles {
    fn from(pii: &BuiltinPii) -> Self {
        Self {
            enabled: pii.enabled,
            email: pii.email != PiiAction::Off,
            phone: pii.phone != PiiAction::Off,
            id_card: pii.id_card != PiiAction::Off,
            bank_card: pii.bank_card != PiiAction::Off,
        }
    }
}

/// Handle `security_config.get` request
pub async fn handle_get(
    request: JsonRpcRequest,
    config_patcher: Arc<ConfigPatcher>,
) -> JsonRpcResponse {
    let readback = || -> std::io::Result<Value> {
        let doc = toml_io::read_snapshot(config_patcher.config_path())?;
        let snapshot = SecuritySnapshot::from_document(&doc);
        serde_json::to_value(SecurityReadback {
            config: &snapshot.config,
            revision: snapshot.revision()?,
            builtin_pii: (&snapshot.builtin_pii).into(),
        })
        .map_err(std::io::Error::other)
    };
    match readback() {
        Ok(result) => JsonRpcResponse::success(request.id, result),
        Err(err) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to read security config: {err}"),
        ),
    }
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

    let update: SecurityUpdate = match serde_json::from_value(params) {
        Ok(c) => c,
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("Invalid security config: {e}"),
            )
        }
    };

    // Reject any custom regex that would silently fail to compile at runtime,
    // rather than persist a rule the user believes is active. This is the
    // authoritative gate (a scripted client bypasses the panel entirely).
    if let Err(invalid) = validate_custom_patterns(&update.config) {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!("Invalid regex pattern(s): {}", invalid.join("; ")),
        );
    }

    let result = toml_io::edit_snapshot(config_patcher.config_path(), |doc| {
        let current = SecuritySnapshot::from_document(doc);
        if let Some(expected) = update.expected_revision {
            if expected != current.revision()? {
                return Err(SecurityWriteError::Conflict);
            }
        }

        if !update
            .config
            .network_access
            .matches_bind_address(&current.host)
        {
            toml_io::write_gateway_host(doc, update.config.network_access.to_bind_address())?;
        }
        let incoming = &update.config;
        if current.config.ssrf_changed(incoming) {
            toml_io::write_ssrf_config(doc, incoming)?;
        }
        if current.config.shell_security != incoming.shell_security {
            toml_io::write_shell_security(doc, &incoming.shell_security)?;
        }
        if current.config.custom_pii_rules != incoming.custom_pii_rules {
            toml_io::write_custom_pii_rules(doc, &incoming.custom_pii_rules)?;
        }
        if current.config.secrets_protection != incoming.secrets_protection {
            toml_io::write_secrets_protection(doc, &incoming.secrets_protection)?;
        }
        if current.config.sandbox_rate_limit != incoming.sandbox_rate_limit {
            rate_limit::write_sandbox_rate_limit(doc, &incoming.sandbox_rate_limit)?;
        }
        if let Some(patch) = update.builtin_pii {
            toml_io::write_builtin_pii(doc, &current.builtin_pii, patch)?;
        }

        // The privacy watcher hot-reloads both built-in and custom PII.
        Ok(current.needs_restart(&SecuritySnapshot::from_document(doc)))
    });
    let needs_restart = match result {
        Ok(restart) => restart,
        Err(SecurityWriteError::Conflict) => {
            return JsonRpcResponse::error(
                request.id,
                REVISION_CONFLICT,
                "Security settings changed since they were loaded",
            );
        }
        Err(SecurityWriteError::Storage(err)) => {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to save security config: {err}"),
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
    use crate::config::{backup::ConfigBackup, Config};
    use crate::utils::paths::AlephHomeEnvGuard;
    use serde_json::json;
    use std::path::PathBuf;

    struct SecurityFixture {
        _home_guard: AlephHomeEnvGuard,
        _home: tempfile::TempDir,
        path: PathBuf,
        patcher: Arc<ConfigPatcher>,
        event_bus: Arc<GatewayEventBus>,
    }

    impl SecurityFixture {
        fn new(contents: &str, alternate_path: bool) -> Self {
            let home = tempfile::tempdir().unwrap();
            let home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
            let effective_path = Config::effective_path();
            let path = if alternate_path {
                effective_path.with_file_name("patcher.toml")
            } else {
                effective_path
            };
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, contents).unwrap();
            let patcher = Arc::new(ConfigPatcher::new(
                Arc::new(tokio::sync::RwLock::new(Config::default())),
                path.clone(),
                ConfigBackup::new(home.path().join("backups"), 1),
            ));
            Self {
                _home_guard: home_guard,
                _home: home,
                path,
                patcher,
                event_bus: Arc::new(GatewayEventBus::new()),
            }
        }

        async fn get(&self) -> JsonRpcResponse {
            handle_get(
                JsonRpcRequest::new("security_config.get", None, None),
                self.patcher.clone(),
            )
            .await
        }

        async fn update(&self, params: Value) -> JsonRpcResponse {
            handle_update(
                JsonRpcRequest::new("security_config.update", Some(params), None),
                self.patcher.clone(),
                self.event_bus.clone(),
            )
            .await
        }

        fn saved(&self) -> String {
            std::fs::read_to_string(&self.path).unwrap()
        }
    }

    #[tokio::test]
    async fn transaction_uses_patcher_path_and_preserves_unowned_keys() {
        let fixture = SecurityFixture::new(
            "[gateway]\nhost = '127.0.0.2'\nmarker = 'keep'\n\
             [other]\nvalue = 42\n\
             [ssrf]\nmax_redirects = 5\nmarker = 'keep'\n\
             [security.ssrf]\nallow_tool_private_network = true\nmax_redirects = 4\nmarker = 'keep'\n",
            true,
        );
        let effective_path = Config::effective_path();
        let other_document = "[gateway]\nhost = '127.0.0.1'\n";
        std::fs::write(&effective_path, other_document).unwrap();

        let mut params = fixture.get().await.result.unwrap();
        assert_eq!(params["ssrf_max_redirects"], 4);
        assert_eq!(params["ssrf_allow_private_network"], true);
        params["ssrf_max_redirects"] = json!(6);
        let response = fixture.update(params).await;
        assert!(response.is_success(), "{response:?}");
        assert_eq!(response.result.unwrap()["needs_restart"], true);
        assert_eq!(
            std::fs::read_to_string(effective_path).unwrap(),
            other_document
        );
        let doc: toml::Table = fixture.saved().parse().unwrap();
        assert_eq!(doc["gateway"]["host"].as_str(), Some("127.0.0.2"));
        assert_eq!(doc["gateway"]["marker"].as_str(), Some("keep"));
        assert_eq!(doc["other"]["value"].as_integer(), Some(42));
        assert_eq!(doc["ssrf"]["marker"].as_str(), Some("keep"));
        assert_eq!(doc["security"]["ssrf"]["marker"].as_str(), Some("keep"));
        assert_eq!(fixture.get().await.result.unwrap()["ssrf_max_redirects"], 6);
    }

    #[tokio::test]
    async fn invalid_security_pattern_leaves_bytes_intact() {
        let original = "[gateway]\nhost = '127.0.0.1'\n";
        let fixture = SecurityFixture::new(original, false);
        let response = fixture
            .update(json!({
                "network_access": "allnetworks",
                "custom_pii_rules": [{"name": "invalid", "pattern": "[unclosed"}]
            }))
            .await;
        assert_eq!(response.error.unwrap().code, INVALID_PARAMS);
        assert_eq!(fixture.saved(), original);
    }

    #[tokio::test]
    async fn late_security_edit_failure_leaves_bytes_intact() {
        let original = "[gateway]\nhost = '127.0.0.1'\n";
        let fixture = SecurityFixture::new(original, false);
        let mut params = fixture.get().await.result.unwrap();
        params["network_access"] = json!("allnetworks");
        params["sandbox_rate_limit"]["read"]["window_secs"] = json!(u64::MAX);
        let response = fixture.update(params).await;
        assert!(!response.is_success(), "{response:?}");
        assert_eq!(fixture.saved(), original);
    }

    #[tokio::test]
    async fn update_refuses_malformed_document() {
        let original = "[not_closed\nvalue = 1\n";
        let fixture = SecurityFixture::new(original, false);
        let read = fixture.get().await;
        let write = fixture
            .update(json!({"network_access": "allnetworks"}))
            .await;
        assert!(!read.is_success(), "{read:?}");
        assert!(!write.is_success(), "{write:?}");
        assert_eq!(fixture.saved(), original);
    }

    #[tokio::test]
    async fn missing_security_document_can_be_created_at_the_loaded_revision() {
        let fixture = SecurityFixture::new("", false);
        std::fs::remove_file(&fixture.path).unwrap();
        let mut update = fixture.get().await.result.unwrap();
        update["expected_revision"] = update["revision"].clone();
        update["ssrf_max_redirects"] = json!(7);

        let response = fixture.update(update).await;
        assert!(response.is_success(), "{response:?}");
        assert_eq!(fixture.get().await.result.unwrap()["ssrf_max_redirects"], 7);
    }

    #[tokio::test]
    async fn stale_security_revision_leaves_bytes_intact() {
        let fixture = SecurityFixture::new("[privacy]\nemail = 'warn'\n", false);
        let mut first = fixture.get().await.result.unwrap();
        first["expected_revision"] = first["revision"].clone();
        let mut second = first.clone();
        first["ssrf_max_redirects"] = json!(7);
        second["ssrf_max_redirects"] = json!(8);
        let response = fixture.update(first).await;
        assert!(response.is_success(), "{response:?}");
        let committed = fixture.saved();
        assert_eq!(
            fixture.update(second).await.error.unwrap().code,
            REVISION_CONFLICT
        );
        assert_eq!(fixture.saved(), committed);

        let mut draft = fixture.get().await.result.unwrap();
        draft["expected_revision"] = draft["revision"].clone();
        let mut edited: toml::Table = committed.parse().unwrap();
        edited
            .get_mut("privacy")
            .unwrap()
            .as_table_mut()
            .unwrap()
            .insert(
                "email".to_string(),
                toml::Value::String("block".to_string()),
            );
        let external = toml::to_string(&edited).unwrap();
        std::fs::write(&fixture.path, &external).unwrap();
        assert_eq!(
            fixture.update(draft).await.error.unwrap().code,
            REVISION_CONFLICT
        );
        assert_eq!(fixture.saved(), external);
    }

    #[tokio::test]
    async fn old_security_update_preserves_builtin_pii() {
        let fixture = SecurityFixture::new("[privacy]\nemail = 'warn'\nphone = 'off'\n", false);
        let response = fixture.update(json!({"ssrf_max_redirects": 7})).await;
        assert!(response.is_success(), "{response:?}");
        let doc: toml::Table = fixture.saved().parse().unwrap();
        assert_eq!(doc["privacy"]["email"].as_str(), Some("warn"));
        assert_eq!(doc["privacy"]["phone"].as_str(), Some("off"));
    }

    #[tokio::test]
    async fn builtin_pii_and_custom_rules_save_without_restart() {
        let fixture = SecurityFixture::new(
            "[privacy]\npii_filtering = false\nemail = 'warn'\nphone = 'off'\n",
            false,
        );
        let mut params = fixture.get().await.result.unwrap();
        params["expected_revision"] = params["revision"].clone();
        params["builtin_pii"] = json!({"enabled": true, "email": true, "phone": true});
        params["custom_pii_rules"] = json!([{"name": "test-rule", "pattern": "QA-[A-Z]{4}"}]);
        let response = fixture.update(params).await;
        assert!(response.is_success(), "{response:?}");
        assert_eq!(response.result.unwrap()["needs_restart"], false);
        let doc: toml::Table = fixture.saved().parse().unwrap();
        assert_eq!(doc["privacy"]["pii_filtering"].as_bool(), Some(true));
        assert_eq!(doc["privacy"]["email"].as_str(), Some("warn"));
        assert_eq!(doc["privacy"]["phone"].as_str(), Some("block"));
        let result = fixture.get().await.result.unwrap();
        assert_eq!(result["builtin_pii"]["enabled"], true);
        assert_eq!(result["builtin_pii"]["phone"], true);
        assert_eq!(result["custom_pii_rules"][0]["name"], "test-rule");
    }

    #[tokio::test]
    async fn boot_time_security_fields_report_restart_after_commit() {
        let fixture = SecurityFixture::new(
            "[sandbox.rate_limit.read]\nmax_requests = 60\ncustom_metadata = 'keep'\n",
            false,
        );
        for (key, value) in [
            ("shell_security", json!({"enable_custom_patterns": true})),
            (
                "secrets_protection",
                json!({"virtual_keys": [{"alias": "example", "secret_name": "reference"}]}),
            ),
            ("sandbox_rate_limit", json!({"read": {"max_requests": 90}})),
        ] {
            let mut params = fixture.get().await.result.unwrap();
            params["expected_revision"] = params["revision"].clone();
            params[key] = value;
            let response = fixture.update(params).await;
            assert!(response.is_success(), "{key}: {response:?}");
            assert_eq!(response.result.unwrap()["needs_restart"], true, "{key}");
        }
        let doc: toml::Table = fixture.saved().parse().unwrap();
        let read = &doc["sandbox"]["rate_limit"]["read"];
        assert_eq!(read["custom_metadata"].as_str(), Some("keep"));
        assert_eq!(read["max_requests"].as_integer(), Some(90));
    }

    #[tokio::test]
    async fn security_revision_ignores_unrelated_edits() {
        let fixture = SecurityFixture::new("[search]\nmarker = 'old'\n", false);
        let mut params = fixture.get().await.result.unwrap();
        params["expected_revision"] = params["revision"].clone();
        params["ssrf_max_redirects"] = json!(7);
        std::fs::write(&fixture.path, "[search]\nmarker = 'new'\n").unwrap();
        let response = fixture.update(params).await;
        assert!(response.is_success(), "{response:?}");
        let doc: toml::Table = fixture.saved().parse().unwrap();
        assert_eq!(doc["search"]["marker"].as_str(), Some("new"));
    }

    fn cfg_from(json: serde_json::Value) -> SecurityConfig {
        serde_json::from_value(json).expect("valid SecurityConfig json")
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
