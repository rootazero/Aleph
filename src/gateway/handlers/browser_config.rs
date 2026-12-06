//! Browser configuration RPC handlers
//!
//! Provides RPC methods for managing browser system settings from the Panel UI.
//!
//! Admin-gated as a family: `gateway::method_admin` lists the `browser_config.`
//! prefix, so both methods here require an operator-tier caller, and
//! `browser_config.update` is additionally named in the mutating-method list.
//! Nothing in this module re-derives that decision — a method added to this
//! file inherits the prefix gate rather than opting into it.

use crate::browser::profile::{BrowserDriver, BrowserSystemConfig, ProfileConfig};
use crate::config::{Config, ReloadImpact};
use crate::gateway::event_bus::{ConfigChangedEvent, GatewayEvent, GatewayEventBus};
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use crate::sync_primitives::Arc;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

/// Browser config for the Panel UI.
///
/// This remains the `browser_config.get` response and the legacy full-update
/// params. Sparse updates use [`BrowserConfigPatch`]. Every legacy field a
/// client may legitimately not know about is `Option` / `#[serde(default)]` —
/// a client built against an older field set must still be able to save, and
/// must be able to tell "the caller wants this off" from "the caller never
/// heard of this switch".
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct BrowserConfigResponse {
    /// Default profile driver: "managed", "existing_session", or "cdp".
    pub default_driver: Option<String>,
    /// Global Playwright CLI headless default.
    ///
    /// The *global* flag only. A `Managed` profile carrying its own `headless`
    /// override wins over it at runtime, so writing this field changes nothing
    /// for that profile — [`Self::headless_shadowed_by`] names which ones.
    pub headless: bool,
    /// `DevTools` profile: "user" (user's Chrome) or "managed" (Aleph-managed instance)
    pub devtools_profile: String,
    /// SSRF protection: block private network access
    pub block_private: bool,
    /// SSRF: blocked domain patterns
    pub blocked_domains: Vec<String>,
    /// SSRF: allowed domain patterns (whitelist mode)
    pub allowed_domains: Vec<String>,
    /// Timeout (seconds) for navigate / `wait_for_text`
    pub nav_timeout_secs: u64,
    /// Timeout (seconds) for other actions (click/fill/type/etc)
    pub action_timeout_secs: u64,

    /// Block navigating to a URL that embeds a credential.
    pub block_secrets_in_url: Option<bool>,
    /// Block form input (type/fill/select/dialog text) that embeds a credential.
    pub block_secrets_in_input: Option<bool>,
    /// Redact credentials out of page-derived text before it reaches the model.
    pub redact_secrets_in_content: Option<bool>,
    /// Report-only: profiles whose own `headless` override shadows [`Self::headless`].
    #[serde(default)]
    pub headless_shadowed_by: Vec<String>,
}

/// A sparse update whose omitted fields preserve the persisted configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowserConfigPatch {
    #[serde(default)]
    default_driver: Option<String>,
    #[serde(default)]
    headless: Option<bool>,
    #[serde(default)]
    devtools_profile: Option<String>,
    #[serde(default)]
    block_private: Option<bool>,
    #[serde(default)]
    blocked_domains: Option<Vec<String>>,
    #[serde(default)]
    allowed_domains: Option<Vec<String>>,
    #[serde(default)]
    nav_timeout_secs: Option<u64>,
    #[serde(default)]
    action_timeout_secs: Option<u64>,
    #[serde(default)]
    block_secrets_in_url: Option<bool>,
    #[serde(default)]
    block_secrets_in_input: Option<bool>,
    #[serde(default)]
    redact_secrets_in_content: Option<bool>,
}

enum BrowserConfigUpdate {
    Legacy(BrowserConfigResponse),
    Patch(BrowserConfigPatch),
    Direct(BrowserConfigPatch),
}

fn parse_update(params: serde_json::Value) -> Result<BrowserConfigUpdate, String> {
    let serde_json::Value::Object(mut fields) = params else {
        return Err("browser settings must be an object".into());
    };
    fields.remove("idempotency_key");
    fields.remove("traceparent");
    if let Some(patch) = fields.remove("patch") {
        if !fields.is_empty() {
            return Err("patch cannot be mixed with legacy full-update fields".into());
        }
        let Some(fields) = patch.as_object() else {
            return Err("patch must be a non-empty object".into());
        };
        if fields.is_empty() {
            return Err("patch must contain at least one field".into());
        }
        if let Some((field, _)) = fields.iter().find(|(_, value)| value.is_null()) {
            return Err(format!("patch.{field} must not be null"));
        }
        return serde_json::from_value(patch)
            .map(BrowserConfigUpdate::Patch)
            .map_err(|error| error.to_string());
    }

    let value = serde_json::Value::Object(fields);
    if let Ok(legacy) = BrowserConfigResponse::deserialize(&value) {
        return Ok(BrowserConfigUpdate::Legacy(legacy));
    }
    let fields = value.as_object().expect("the direct payload is an object");
    if fields.iter().any(|(key, value)| {
        value.is_null()
            && !matches!(
                key.as_str(),
                "default_driver"
                    | "block_secrets_in_url"
                    | "block_secrets_in_input"
                    | "redact_secrets_in_content"
            )
    }) {
        return Err("Browser settings that require a value must not be null".into());
    }
    if fields.values().all(serde_json::Value::is_null) {
        return Err("Provide at least one browser setting".into());
    }
    let direct: BrowserConfigPatch =
        serde_json::from_value(value).map_err(|error| error.to_string())?;
    if direct.nav_timeout_secs == Some(0) || direct.action_timeout_secs == Some(0) {
        return Err("Browser timeouts must be positive whole seconds".into());
    }
    Ok(BrowserConfigUpdate::Direct(direct))
}

/// Project the persisted browser config into the shape this surface speaks.
///
/// One projection, two callers: the `get` response and the `ConfigChanged`
/// payload that `update` broadcasts. The payload used to echo the *request*,
/// which is not the same value as what landed — a request omits any switch its
/// client does not know about, so a subscriber refreshing from the event would
/// read a hole where the config on disk has a value.
fn snapshot(browser: &BrowserSystemConfig) -> BrowserConfigResponse {
    // Find the "default" profile's driver, or fallback to "managed"
    let default_driver = Some(
        browser
            .profiles
            .get("default")
            .map_or(BrowserDriver::default(), |p| p.driver)
            .as_wire()
            .to_string(),
    );

    // DevTools profile: "user" (Your Chrome) unless explicitly set to Managed
    let devtools_profile = if browser
        .profiles
        .get("user")
        .is_some_and(|p| p.driver == BrowserDriver::Managed)
    {
        "managed"
    } else {
        "user"
    }
    .to_string();

    BrowserConfigResponse {
        default_driver,
        headless: browser.playwright_cli.headless,
        devtools_profile,
        block_private: browser.policy.block_private,
        blocked_domains: browser.policy.blocked_domains.clone(),
        allowed_domains: browser.policy.allowed_domains.clone(),
        nav_timeout_secs: browser.playwright_cli.nav_timeout_secs,
        action_timeout_secs: browser.playwright_cli.action_timeout_secs,
        block_secrets_in_url: Some(browser.policy.block_secrets_in_url),
        block_secrets_in_input: Some(browser.policy.block_secrets_in_input),
        redact_secrets_in_content: Some(browser.policy.redact_secrets_in_content),
        headless_shadowed_by: headless_shadowed_by(browser),
    }
}

/// What `handle_update` makes of the driver string a client sent.
///
/// Two different questions, two different answers (R70):
/// - `wire = None` — the caller's request does not carry this field at all.
///   That means "I am not changing this", the same absent-means-unchanged
///   rule the three secret-exfiltration switches use, so the persisted driver
///   is kept.
/// - `wire = Some(s)` where `s` is not one of [`BrowserDriver::ALL`]'s wire
///   spellings — the caller sent something and this server does not
///   understand it. That is refused, naming the field and listing the values
///   it accepts, rather than silently kept: the old `== "existing_session" ?
///   … : Managed` shape coerced every unrecognised value to `Managed`, and
///   silently falling back to whatever was already persisted is the same
///   report-success no-op shape (判据 §11) wearing a friendlier value — either
///   way the operator's save reports success while discarding what they
///   typed.
fn driver_from_update(wire: Option<&str>, current: BrowserDriver) -> Result<BrowserDriver, String> {
    match wire {
        None => Ok(current),
        Some(s) => BrowserDriver::from_wire(s).ok_or_else(|| {
            let accepted: Vec<&str> = BrowserDriver::ALL.iter().map(|d| d.as_wire()).collect();
            format!(
                "default_driver: unrecognised value {s:?}; accepted values are {}",
                accepted.join(", ")
            )
        }),
    }
}

/// Profiles whose own `headless` override shadows the global toggle.
///
/// Both launching drivers resolve it as
/// `profile.headless.unwrap_or(playwright_cli.headless)` — `Managed` in
/// `ProfileManager::get_backend` (`manager.rs:456`) and `Cdp` in
/// `ProfileManager::launch_request_for` (`manager.rs:530`, whose `req.headless`
/// both `ChromiumLauncher` and `ObscuraLauncher` read) — so a profile that sets
/// the override wins and the global switch this surface writes is inert *for
/// that profile*: the toggle appears to do nothing, with nothing on screen
/// saying why. Naming the shadowing profiles is deliberately all this surface
/// does about it: clearing an override the operator hand-wrote into
/// `config.toml` would silently discard a setting they chose.
///
/// **This filter used to read `driver == Managed`.** That described the world
/// correctly while `Cdp` was opt-in; `71d973920` made `Cdp` the auto-injected
/// `default` profile's driver, at which point the list that exists to name the
/// shadowing profiles could not name the one profile every install has
/// (判据 §5 — a membership list only covers the day it was written). The
/// predicate is now stated as its own question — *does this driver read
/// `headless` at all* — so a fourth driver has to be answered rather than
/// silently excluded, and
/// [`self::tests::every_driver_that_reads_headless_is_named_by_the_shadow_list`]
/// is the falsifier.
///
/// `ExistingSession` profiles are absent on purpose — that driver builds a
/// `ChromeMcpBackend`, which never reads headless at all, so listing them
/// would be a false alarm.
///
/// One honest caveat about the `Cdp`/obscura pair, so the list is not read as
/// saying more than it does: obscura has no headed mode and no `--headless`
/// flag, so it logs a warning and proceeds headless whatever the resolved
/// value was. The profile's override still WINS over the global switch there —
/// which is what this list claims — but on that engine the global switch was
/// inert for that profile either way. The claim is about which value is
/// consulted, not about what the engine does with it.
///
/// Sorted, because `profiles` is a `HashMap` and an operator-facing list whose
/// order changes between two reads of an unchanged config reads as a change.
fn headless_shadowed_by(browser: &BrowserSystemConfig) -> Vec<String> {
    let mut names: Vec<String> = browser
        .profiles
        .iter()
        .filter(|(_, p)| driver_reads_headless(p.driver) && p.headless.is_some())
        .map(|(name, _)| name.clone())
        .collect();
    names.sort();
    names
}

/// Whether a profile on this driver ever consults `headless`.
///
/// Written as a total `match` rather than an inequality so a new
/// `BrowserDriver` variant is a COMPILE error here — the shape that failed was
/// a membership list that stayed green while the default moved out from under
/// it, and an inequality would have the same hole one variant later.
const fn driver_reads_headless(driver: BrowserDriver) -> bool {
    match driver {
        // `get_backend` resolves it into `SessionLaunch::from_profile`.
        BrowserDriver::Managed => true,
        // `ChromeMcpBackend` attaches to a browser the user already started;
        // there is no launch to make headless.
        BrowserDriver::ExistingSession => false,
        // `launch_request_for` resolves it into `LaunchRequest::headless`,
        // which both engine launchers read.
        BrowserDriver::Cdp => true,
    }
}

fn devtools_driver(wire: &str) -> Result<BrowserDriver, String> {
    match wire {
        "user" => Ok(BrowserDriver::ExistingSession),
        "managed" => Ok(BrowserDriver::Managed),
        other => Err(format!(
            "devtools_profile: unrecognised value {other:?}; accepted values are user, managed"
        )),
    }
}

fn set_default_driver(browser: &mut BrowserSystemConfig, driver: BrowserDriver) {
    if let Some(profile) = browser.profiles.get_mut("default") {
        profile.driver = driver;
    } else {
        browser.profiles.insert(
            "default".to_string(),
            ProfileConfig {
                driver,
                ..Default::default()
            },
        );
    }
}

fn set_devtools_driver(browser: &mut BrowserSystemConfig, driver: BrowserDriver) {
    if let Some(profile) = browser.profiles.get_mut("user") {
        profile.driver = driver;
    } else {
        browser.profiles.insert(
            "user".to_string(),
            ProfileConfig {
                driver,
                browser: crate::browser::profile::BrowserType::Chrome,
                ..Default::default()
            },
        );
    }
}

fn apply_browser_settings(
    browser: &mut BrowserSystemConfig,
    update: BrowserConfigUpdate,
) -> Result<(), String> {
    let (fields, legacy) = match update {
        BrowserConfigUpdate::Legacy(update) => (
            BrowserConfigPatch {
                default_driver: update.default_driver,
                devtools_profile: Some(update.devtools_profile),
                headless: Some(update.headless),
                nav_timeout_secs: Some(update.nav_timeout_secs),
                action_timeout_secs: Some(update.action_timeout_secs),
                block_private: Some(update.block_private),
                blocked_domains: Some(update.blocked_domains),
                allowed_domains: Some(update.allowed_domains),
                block_secrets_in_url: update.block_secrets_in_url,
                block_secrets_in_input: update.block_secrets_in_input,
                redact_secrets_in_content: update.redact_secrets_in_content,
            },
            true,
        ),
        BrowserConfigUpdate::Direct(fields) => (fields, false),
        BrowserConfigUpdate::Patch(patch) => {
            if patch
                .nav_timeout_secs
                .is_some_and(|v| !(5..=300).contains(&v))
            {
                return Err("patch.nav_timeout_secs must be between 5 and 300 seconds".into());
            }
            if patch
                .action_timeout_secs
                .is_some_and(|v| !(1..=60).contains(&v))
            {
                return Err("patch.action_timeout_secs must be between 1 and 60 seconds".into());
            }
            (patch, false)
        }
    };

    // A legacy full write always materializes the default profile, using its
    // existing driver when the client omits default_driver.
    if legacy || fields.default_driver.is_some() {
        let current = browser
            .profiles
            .get("default")
            .map_or(BrowserDriver::default(), |profile| profile.driver);
        set_default_driver(
            browser,
            driver_from_update(fields.default_driver.as_deref(), current)?,
        );
    }
    if let Some(wire) = fields.devtools_profile {
        set_devtools_driver(browser, devtools_driver(&wire)?);
    }
    if let Some(value) = fields.headless {
        browser.playwright_cli.headless = value;
    }
    if let Some(value) = fields.nav_timeout_secs {
        browser.playwright_cli.nav_timeout_secs = value;
    }
    if let Some(value) = fields.action_timeout_secs {
        browser.playwright_cli.action_timeout_secs = value;
    }
    if let Some(value) = fields.block_private {
        browser.policy.block_private = value;
    }
    if let Some(value) = fields.blocked_domains {
        browser.policy.blocked_domains = value;
    }
    if let Some(value) = fields.allowed_domains {
        browser.policy.allowed_domains = value;
    }
    if let Some(value) = fields.block_secrets_in_url {
        browser.policy.block_secrets_in_url = value;
    }
    if let Some(value) = fields.block_secrets_in_input {
        browser.policy.block_secrets_in_input = value;
    }
    if let Some(value) = fields.redact_secrets_in_content {
        browser.policy.redact_secrets_in_content = value;
    }
    Ok(())
}

// =============================================================================
// RPC Handlers
// =============================================================================

/// Get browser configuration
pub async fn handle_get(request: JsonRpcRequest, config: Arc<RwLock<Config>>) -> JsonRpcResponse {
    let cfg = config.read().await;
    let response = snapshot(&cfg.general.browser);

    match serde_json::to_value(&response) {
        Ok(value) => JsonRpcResponse::success(request.id, value),
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to serialize config: {e}"),
        ),
    }
}

/// Persist browser settings and report whether the active provider applied them.
pub async fn handle_update(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    provider: Option<crate::gateway::browser_provider::BrowserProviderRuntime>,
) -> JsonRpcResponse {
    let params = match request.params {
        Some(p) => p,
        None => {
            return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Missing params");
        }
    };

    let update = match parse_update(params) {
        Ok(u) => u,
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };

    let (effective, apply) = {
        let mut cfg = config.write().await;

        // Validate and preflight a candidate before exposing it to readers.
        let mut browser = cfg.general.browser.clone();
        if let Err(msg) = apply_browser_settings(&mut browser, update) {
            return JsonRpcResponse::error(request.id, INVALID_PARAMS, msg);
        }

        // K3 (§9): the same engine/driver contradiction load-time
        // `Config::validate` refuses must be refused here too, not merely
        // producible here. Without this, a profile that separately carries
        // `engine = "obscura"` (hand-edited into config.toml, or once a later
        // task exposes it in the Panel) survives a save that only changes its
        // `driver` back to a legacy value — landing a config file that the
        // very next boot's `Config::validate()` would refuse to load. One
        // rule, checked through the one function
        // `browser::profile::validate_engine_driver` lives in — not
        // re-derived here as a second, drifting copy of the same question
        // (判据 §1, §9).
        //
        // Checked against the CLONE, before `cfg.general.browser` is touched:
        // a refusal here must leave the live config exactly as it was, not
        // merely leave the file on disk as it was.
        if let Err(msg) = browser.validate() {
            return JsonRpcResponse::error(request.id, INVALID_PARAMS, msg);
        }

        // Preflight against the unmodified live config, substituting only the
        // candidate browser settings. An early refusal therefore needs no
        // rollback and cannot leak the candidate into shared state.
        let desired = provider
            .as_ref()
            .map(|runtime| {
                let mut desired =
                    crate::gateway::browser_provider::BrowserProviderDesired::from_config(&cfg);
                desired.settings = browser.clone();
                runtime.preflight(&desired).map(|()| desired)
            })
            .transpose();
        let desired = match desired {
            Ok(desired) => desired,
            Err(error) => {
                return JsonRpcResponse::error(request.id, INVALID_PARAMS, error.to_string());
            }
        };
        // Save to disk before publishing the candidate to the running config.
        // Keep the previous section so a failed save can restore shared state.
        let previous = std::mem::replace(&mut cfg.general.browser, browser);
        if let Err(e) = cfg.save_incremental(&["general.browser"]) {
            cfg.general.browser = previous;
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to save config: {e}"),
            );
        }

        let apply = provider
            .as_ref()
            .zip(desired)
            .map(|(runtime, desired)| runtime.submit_reconcile(desired));
        (snapshot(&cfg.general.browser), apply)
    };
    let receipt = match apply {
        Some(apply) => apply.wait().await,
        None => None,
    };
    let applied = receipt.as_ref().is_some_and(|receipt| receipt.applied);
    let impact = if applied {
        ReloadImpact::Live
    } else {
        ReloadImpact::Restart
    };

    // Broadcast change event — carrying what landed, not what was asked for.
    let event = GatewayEvent::ConfigChanged(ConfigChangedEvent {
        section: Some("browser".to_string()),
        value: serde_json::to_value(&effective).unwrap_or(serde_json::Value::Null),
        timestamp: chrono::Utc::now().timestamp_millis(),
    });
    let _ = event_bus.publish_gateway_event(&event);

    // These categories share the Provider acknowledgement. Keep their
    // separate wire keys for callers that display per-category impact.
    let mut reload_impact = impact.wire(impact.user_hint_zh());
    if let Some(obj) = reload_impact.as_object_mut() {
        obj.insert(
            "by_field".to_string(),
            serde_json::json!({
                "ssrf_policy": impact,
                "profile_drivers": impact,
                "playwright_cli": impact,
            }),
        );
    }

    JsonRpcResponse::success(
        request.id,
        serde_json::json!({
            "success": true,
            "reload_impact": reload_impact,
            "headless_shadowed_by": effective.headless_shadowed_by,
            "provider": receipt.map(|receipt| serde_json::json!({
                "persisted": receipt.persisted,
                "applied": receipt.applied,
                "generation": receipt.snapshot.generation,
                "config_revision": receipt.snapshot.config_revision,
                "error": receipt.error.map(|error| error.to_string()),
            })),
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::profile::BrowserType;
    use crate::config::Config;
    use crate::utils::paths::AlephHomeEnvGuard;
    use serde_json::json;

    fn make_config() -> Arc<RwLock<Config>> {
        Arc::new(RwLock::new(Config::default()))
    }

    fn make_event_bus() -> Arc<GatewayEventBus> {
        Arc::new(GatewayEventBus::new())
    }

    /// The legacy full request, including clients that predate credential protection.
    fn base_params() -> serde_json::Value {
        json!({
            "default_driver": "managed",
            "headless": true,
            "devtools_profile": "user",
            "block_private": true,
            "blocked_domains": [],
            "allowed_domains": [],
            "nav_timeout_secs": 30,
            "action_timeout_secs": 10,
        })
    }

    async fn update(config: &Arc<RwLock<Config>>, params: serde_json::Value) -> JsonRpcResponse {
        let request = JsonRpcRequest::with_id("browser_config.update", Some(params), json!(1));
        handle_update(request, Arc::clone(config), make_event_bus(), None).await
    }

    async fn get(config: &Arc<RwLock<Config>>) -> serde_json::Value {
        let request = JsonRpcRequest::with_id("browser_config.get", None, json!(1));
        handle_get(request, Arc::clone(config))
            .await
            .result
            .expect("browser_config.get must succeed on a default config")
    }

    #[tokio::test]
    async fn sparse_updates_merge_into_current_settings() {
        let home = tempfile::tempdir().unwrap();
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
        let config = make_config();
        let before = get(&config).await;
        assert!(
            update(&config, json!({"blocked_domains": ["example.test"]}))
                .await
                .error
                .is_none()
        );
        let (nav, action) = tokio::join!(
            update(&config, json!({"nav_timeout_secs": 43})),
            update(&config, json!({"action_timeout_secs": 17})),
        );
        assert!(nav.error.is_none());
        assert!(action.error.is_none());
        assert_eq!(
            get(&config).await["blocked_domains"],
            json!(["example.test"])
        );
        assert!(update(
            &config,
            json!({"blocked_domains": [], "default_driver": null, "block_secrets_in_url": null}),
        )
        .await
        .error
        .is_none());
        let mut expected = before;
        expected["nav_timeout_secs"] = json!(43);
        expected["action_timeout_secs"] = json!(17);
        expected["blocked_domains"] = json!([]);
        assert_eq!(get(&config).await, expected);
    }

    #[tokio::test]
    async fn empty_and_invalid_sparse_updates_leave_configuration_untouched() {
        let home = tempfile::tempdir().unwrap();
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
        let config = make_config();
        let before = get(&config).await;
        for params in [
            json!({}),
            json!({"headless_shadowed_by": ["report-only"]}),
            json!({"headless": false, "nav_timeout_secs": 0}),
            json!({"headless": false, "block_private": null}),
            json!({"headless": false, "blocked_domains": null}),
            json!({"headless": false, "devtools_profile": null}),
            json!({"headless": false, "nav_timeout_secs": null}),
            json!({"action_timeout_secs": 0}),
        ] {
            assert_eq!(
                update(&config, params).await.error.unwrap().code,
                INVALID_PARAMS
            );
            assert_eq!(get(&config).await, before);
        }
        assert!(!Config::effective_path().exists());
    }

    #[tokio::test]
    async fn provider_preflight_rejection_preserves_browser_configuration() {
        use crate::gateway::browser_provider::{BrowserProviderDesired, BrowserProviderRuntime};

        let home = tempfile::tempdir().unwrap();
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
        let mut config = Config::default();
        config.policies.browser.enabled = true;
        let provider = BrowserProviderRuntime::new(
            home.path().join("absent-server"),
            home.path().join("ownership"),
            BrowserProviderDesired::from_config(&config),
        );
        config.policies.browser.provider_revision = Some("missing".into());
        config.save().unwrap();
        let disk = std::fs::read(Config::effective_path()).unwrap();
        let config = Arc::new(RwLock::new(config));
        let before = get(&config).await;
        let mut params = base_params();
        params["nav_timeout_secs"] = json!(43);
        let request = JsonRpcRequest::with_id("browser_config.update", Some(params), json!(1));
        let response =
            handle_update(request, config.clone(), make_event_bus(), Some(provider)).await;
        assert_eq!(response.error.unwrap().code, INVALID_PARAMS);
        assert_eq!(get(&config).await, before);
        assert_eq!(std::fs::read(Config::effective_path()).unwrap(), disk);
    }

    #[tokio::test]
    async fn invalid_devtools_profile_leaves_shared_config_unchanged() {
        let home = tempfile::tempdir().unwrap();
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
        let config = make_config();
        let before = serde_json::to_value(&config.read().await.general.browser).unwrap();
        for invalid in ["usr", "existing_session", ""] {
            let mut params = base_params();
            params["devtools_profile"] = json!(invalid);
            let response = update(&config, params).await;
            assert_eq!(response.error.unwrap().code, INVALID_PARAMS);
            assert_eq!(
                serde_json::to_value(&config.read().await.general.browser).unwrap(),
                before,
            );
        }
    }

    #[tokio::test]
    async fn save_failure_restores_browser_config() {
        let home = tempfile::tempdir().unwrap();
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
        // A directory at the config path fails saving even when run as root.
        std::fs::create_dir_all(Config::effective_path()).unwrap();
        let config = make_config();
        let before = serde_json::to_value(&config.read().await.general.browser).unwrap();
        let mut params = base_params();
        params["headless"] = json!(false);
        params["block_private"] = json!(false);
        let response = update(&config, params).await;
        assert_eq!(response.error.unwrap().code, INTERNAL_ERROR);
        assert_eq!(
            serde_json::to_value(&config.read().await.general.browser).unwrap(),
            before,
        );
    }

    #[tokio::test]
    async fn test_browser_config_exposes_timeouts() {
        let v = get(&make_config()).await;
        assert_eq!(v["nav_timeout_secs"], 30);
        assert_eq!(v["action_timeout_secs"], 10);
    }

    /// L6: `default_driver` became `Option<String>` on a type that serves
    /// BOTH the `get` response and the `update` params. `snapshot` always
    /// wraps it in `Some(..)`, so nothing today sends a bare JSON `null` for
    /// it — but a future outbound `None` would fail deserialization of the
    /// WHOLE `BrowserConfigResponse` in the Panel, not just this field
    /// (`String`, not `Option<String>`, on that side). Pinning "the GET
    /// response's `default_driver` is never null" here means that failure
    /// mode reddens this test instead of surfacing only as a Panel-side
    /// deserialization error nobody connects back to this file.
    #[tokio::test]
    async fn get_response_default_driver_is_never_null() {
        let v = get(&make_config()).await;
        assert_ne!(
            v["default_driver"],
            serde_json::Value::Null,
            "the GET response must always carry a driver string"
        );
        assert!(
            v["default_driver"].is_string(),
            "default_driver must be a JSON string, not null: {:?}",
            v["default_driver"]
        );
    }

    /// The three secret-exfiltration switches must be readable: an operator who
    /// cannot see them cannot know whether page content is being redacted.
    #[tokio::test]
    async fn get_exposes_the_secret_exfiltration_switches() {
        let v = get(&make_config()).await;
        assert_eq!(v["block_secrets_in_url"], true);
        assert_eq!(v["block_secrets_in_input"], true);
        assert_eq!(v["redact_secrets_in_content"], true);
    }

    #[tokio::test]
    async fn update_can_change_a_secret_exfiltration_switch() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());

        let config = make_config();
        let mut params = base_params();
        params["redact_secrets_in_content"] = json!(false);
        assert!(update(&config, params).await.is_success());

        assert_eq!(get(&config).await["redact_secrets_in_content"], false);
        assert!(
            !config
                .read()
                .await
                .general
                .browser
                .policy
                .redact_secrets_in_content,
            "the switch must reach the policy every guard is built from, not just the response"
        );
    }

    /// A client that predates these switches sends eight fields. Its silence
    /// must not be read as "turn them back on".
    #[tokio::test]
    async fn a_client_that_omits_the_switches_leaves_them_unchanged() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());

        let config = make_config();
        config
            .write()
            .await
            .general
            .browser
            .policy
            .block_secrets_in_input = false;

        assert!(update(&config, base_params()).await.is_success());
        assert_eq!(get(&config).await["block_secrets_in_input"], false);
    }

    /// Without a provider runtime, the response can only confirm persistence.
    #[tokio::test]
    async fn ssrf_policy_is_reported_restart_without_a_provider() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());

        let config = make_config();
        let v = update(&config, base_params()).await.result.unwrap();
        assert_eq!(v["reload_impact"]["by_field"]["ssrf_policy"], "restart");
        // The restart-scoped groups are named beside it rather than lumped in.
        assert_eq!(v["reload_impact"]["by_field"]["profile_drivers"], "restart");
        assert_eq!(v["reload_impact"]["by_field"]["playwright_cli"], "restart");
        // The overall verdict is the strongest of the per-field ones, and the
        // wire shape is the same `{kind, hint}` every other config RPC sends.
        assert_eq!(v["reload_impact"]["kind"], "restart");
        assert!(v["reload_impact"]["hint"]
            .as_str()
            .is_some_and(|h| !h.is_empty()));
    }

    #[tokio::test]
    async fn a_cold_provider_records_the_new_policy_and_reports_live() {
        use crate::gateway::browser_provider::{BrowserProviderDesired, BrowserProviderRuntime};

        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
        let config = make_config();
        let desired = BrowserProviderDesired::from_config(&Config::default());
        let runtime = BrowserProviderRuntime::new(
            home.path().join("aleph-server"),
            home.path().join("browser-provider"),
            desired,
        );
        let request = JsonRpcRequest::with_id(
            "browser_config.update",
            Some(json!({"patch": {"block_private": false}})),
            json!(1),
        );
        let response = handle_update(
            request,
            config.clone(),
            make_event_bus(),
            Some(runtime.clone()),
        )
        .await;
        let result = response.result.expect("the policy update succeeded");
        assert_eq!(result["reload_impact"]["by_field"]["ssrf_policy"], "live");
        assert_eq!(result["provider"]["persisted"], true);
        assert_eq!(result["provider"]["applied"], true);
        let config = config.read().await;
        assert!(!config.general.browser.policy.block_private);
        assert!(!runtime.config_pending(&BrowserProviderDesired::from_config(&config)));
    }

    /// A `Managed` profile's own override wins over the global toggle, so the
    /// surface has to name it — otherwise the switch silently does nothing.
    #[tokio::test]
    async fn managed_profiles_that_shadow_the_headless_toggle_are_named() {
        let config = make_config();
        {
            let mut cfg = config.write().await;
            let profiles = &mut cfg.general.browser.profiles;
            profiles.insert(
                "default".into(),
                ProfileConfig {
                    driver: BrowserDriver::Managed,
                    headless: Some(false),
                    ..Default::default()
                },
            );
            // ExistingSession never reads headless, so naming it would be a
            // false alarm — it must stay out of the list.
            profiles.insert(
                "user".into(),
                ProfileConfig {
                    driver: BrowserDriver::ExistingSession,
                    browser: BrowserType::Chrome,
                    headless: Some(false),
                    ..Default::default()
                },
            );
        }

        assert_eq!(
            get(&config).await["headless_shadowed_by"],
            json!(["default"])
        );
    }

    /// The shadow list is asked about EVERY driver, not about the two that
    /// existed when it was written.
    ///
    /// The defect this pins: the filter read `driver == Managed`, which was a
    /// correct description of the world until `71d973920` made `Cdp` the
    /// auto-injected `default` profile's driver — after which the list that
    /// exists to name profiles shadowing the global toggle could not name the
    /// one profile every install has (判据 §5).
    ///
    /// The expectation is derived per driver from the one question that
    /// decides it, so this cannot be satisfied by re-listing today's answer:
    /// a fourth variant fails `driver_reads_headless`'s `match` at COMPILE
    /// time, and a wrong answer for an existing variant fails here.
    /// The shared wire vocabulary is exactly `BrowserDriver::ALL`'s, in order.
    ///
    /// `aleph-protocol::browser::BROWSER_DRIVER_WIRE` is what the Panel builds
    /// its radio group from; this enum is what the server means by a driver.
    /// Both sides depend on that crate and neither depends on the other, which
    /// is the only place a wire vocabulary can live without being held twice
    /// and cancelling out (判据 §10). This is the pin that makes the shared
    /// copy a RECORD of the enum rather than a second author: adding a variant
    /// here without adding its spelling there is red.
    #[test]
    fn the_shared_driver_wire_list_is_exactly_this_enums() {
        let from_enum: Vec<&str> = BrowserDriver::ALL.iter().map(|d| d.as_wire()).collect();
        assert_eq!(
            from_enum,
            aleph_protocol::browser::BROWSER_DRIVER_WIRE.to_vec(),
            "the Panel renders one control per BROWSER_DRIVER_WIRE entry; a \
             driver missing from it is a value this server can report and no \
             operator can select, and a stale entry is a control that writes a \
             value `driver_from_update` refuses"
        );
    }

    #[tokio::test]
    async fn every_driver_that_reads_headless_is_named_by_the_shadow_list() {
        for driver in BrowserDriver::ALL {
            let config = make_config();
            {
                let mut cfg = config.write().await;
                cfg.general.browser.profiles.clear();
                cfg.general.browser.profiles.insert(
                    "p".into(),
                    ProfileConfig {
                        driver,
                        browser: BrowserType::Chrome,
                        headless: Some(false),
                        ..Default::default()
                    },
                );
            }
            let listed = get(&config).await["headless_shadowed_by"] == json!(["p"]);
            assert_eq!(
                listed,
                driver_reads_headless(driver),
                "driver {driver:?}: the shadow list says {listed}, but \
                 `driver_reads_headless` says {}. A profile whose override IS \
                 consulted and is not named leaves the operator with a toggle \
                 that silently does nothing; a profile named although its \
                 backend never reads headless is a false alarm.",
                driver_reads_headless(driver)
            );
        }
    }

    #[tokio::test]
    async fn an_unshadowed_config_names_nobody() {
        assert_eq!(
            get(&make_config()).await["headless_shadowed_by"],
            json!([]),
            "the default config carries no override, so the toggle is authoritative"
        );
    }

    /// A GET followed by a PUT must not rewrite the operator's driver: a
    /// value this server itself produced (via `snapshot`) must always
    /// round-trip back through `driver_from_update`, for every driver
    /// including the one the Panel's two radio buttons cannot render.
    #[test]
    fn a_driver_the_panel_cannot_render_still_round_trips_through_a_save() {
        let mut browser = BrowserSystemConfig::default();
        browser.profiles.insert(
            "default".to_string(),
            ProfileConfig {
                driver: BrowserDriver::Cdp,
                ..Default::default()
            },
        );
        let shown = snapshot(&browser);
        assert_eq!(shown.default_driver, Some("cdp".to_string()));

        // What handle_update does with that string, isolated.
        assert_eq!(
            driver_from_update(shown.default_driver.as_deref(), BrowserDriver::Managed),
            Ok(BrowserDriver::Cdp)
        );
        assert_eq!(
            driver_from_update(Some("existing_session"), BrowserDriver::Cdp),
            Ok(BrowserDriver::ExistingSession)
        );
    }

    /// R70, absent half: a request that does not carry `default_driver` at
    /// all is not changing it — the same absent-means-unchanged rule the
    /// three secret-exfiltration switches already use — so the persisted
    /// driver is kept. This is the half that silently rots if only the error
    /// half below gets a test: it is easy to make "garbage errors" true while
    /// accidentally also making "missing errors".
    #[test]
    fn an_absent_driver_field_preserves_the_persisted_value() {
        assert_eq!(
            driver_from_update(None, BrowserDriver::Cdp),
            Ok(BrowserDriver::Cdp)
        );
        assert_eq!(
            driver_from_update(None, BrowserDriver::ExistingSession),
            Ok(BrowserDriver::ExistingSession)
        );
    }

    /// R70, present-but-garbage half: a driver string this server does not
    /// recognise is the caller saying something it does not understand, and
    /// that must be a refusal naming the field and listing what it accepts —
    /// not a silent fallback to whatever was already persisted. Falling back
    /// to the persisted value here would be the very report-success no-op
    /// shape (判据 §11) that motivated dropping the old `== "existing_session"
    /// ? … : Managed` coercion in the first place; it would just wear a
    /// friendlier value.
    #[test]
    fn an_unrecognised_driver_string_is_refused_not_silently_kept() {
        let err = driver_from_update(Some("quantum"), BrowserDriver::Cdp)
            .expect_err("an unrecognised driver string must be refused");
        assert!(err.contains("quantum"), "must quote the bad value: {err}");
        assert!(err.contains("default_driver"), "must name the field: {err}");
        for wire in ["managed", "existing_session", "cdp"] {
            assert!(
                err.contains(wire),
                "must list the accepted values, missing {wire}: {err}"
            );
        }
    }

    /// K3 (§9): the pairing `Config::validate` refuses at load must be
    /// refused here too. Before this fix, a profile that already carried
    /// `engine = "obscura"` with `driver = "cdp"` (a legal, previously-saved
    /// state) could have its driver silently rewritten to a legacy value by a
    /// save that only meant to flip the default driver — landing a config
    /// file the very next boot's `Config::validate()` would refuse to load.
    /// One rule must give the same answer from both doors.
    #[tokio::test]
    async fn saving_a_legacy_driver_over_an_obscura_profile_is_refused_not_persisted() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());

        let config = make_config();
        {
            let mut cfg = config.write().await;
            cfg.general.browser.profiles.insert(
                "default".to_string(),
                ProfileConfig {
                    driver: BrowserDriver::Cdp,
                    engine: Some(crate::browser::engine::Engine::Obscura),
                    ..Default::default()
                },
            );
        }

        let mut params = base_params();
        params["default_driver"] = json!("managed");
        let response = update(&config, params).await;
        assert!(
            !response.is_success(),
            "engine=\"obscura\" + driver=\"managed\" must be refused — the same \
             pairing Config::validate refuses at load"
        );

        // And nothing landed: the profile's driver is still cdp.
        assert_eq!(
            config.read().await.general.browser.profiles["default"].driver,
            BrowserDriver::Cdp,
            "a refused update must not partially persist"
        );
    }

    /// L1: R70's refusal, asserted at the WIRE FACE, not just at
    /// `driver_from_update` in isolation. The two unit tests above prove the
    /// function is falsifiable; neither one proves `handle_update` actually
    /// reaches the `Err` arm and turns it into a refused RPC response —
    /// `base_params()` and every other test-side write in this file only
    /// ever send `"managed"`, so nothing before this test ever drove a
    /// garbage `default_driver` through the real request path (判据 §4: a
    /// test that only proves the function is called is not enough — the
    /// effect at the boundary must be asserted).
    #[tokio::test]
    async fn an_unrecognised_driver_at_the_wire_face_is_refused_not_persisted() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());

        let config = make_config();
        {
            let mut cfg = config.write().await;
            cfg.general.browser.profiles.insert(
                "default".to_string(),
                ProfileConfig {
                    driver: BrowserDriver::Cdp,
                    ..Default::default()
                },
            );
            // A field the update would unconditionally overwrite on any
            // completed run, set to a value `base_params()` disagrees with.
            // This is what lets the second assertion below actually
            // discriminate a true refusal from a fall-through (M3): the
            // driver alone can't — the R70-regression fallback
            // (`Err(_) => current_default`) reads the SAME value this
            // fixture already persisted for "default", so the driver ends up
            // `Cdp` either way. `block_private` has no such coincidence:
            // `base_params()` sends `true`, so it only stays `false` if
            // execution returned before reaching the unconditional
            // `browser.policy.block_private = update.block_private;` line.
            cfg.general.browser.policy.block_private = false;
        }

        let mut params = base_params();
        params["default_driver"] = json!("quantum");
        let response = update(&config, params).await;
        assert!(
            !response.is_success(),
            "an unrecognised driver string must be refused at the wire face, \
             not silently kept — reporting success while discarding what the \
             operator typed is the report-success no-op shape (判据 §11)"
        );

        let persisted = config.read().await;
        // The driver ends up unchanged under EITHER a true refusal or a
        // fall-through that happens to write back the same value — this line
        // alone cannot tell them apart, only that no OTHER driver landed.
        assert_eq!(
            persisted.general.browser.profiles["default"].driver,
            BrowserDriver::Cdp,
            "a refused update must not silently coerce the driver to some \
             other value"
        );
        // This is the assertion that actually discriminates: it only stays
        // false if `handle_update` returned before the unconditional
        // `block_private` write, i.e. before it reached save_incremental at
        // all — not merely before the driver field happened to change.
        assert!(
            !persisted.general.browser.policy.block_private,
            "a refusal must stop BEFORE any field is written and the config \
             is saved, not just before the driver changes — block_private \
             started false and base_params() asks for true; a fall-through \
             that completed the save would have flipped it to true"
        );
    }

    #[tokio::test]
    async fn patch_omissions_preserve_values_and_absent_profiles() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
        let config = make_config();
        {
            let mut cfg = config.write().await;
            cfg.general.browser.profiles.clear();
            cfg.general.browser.profiles.insert(
                "work".into(),
                ProfileConfig {
                    driver: BrowserDriver::Cdp,
                    headless: Some(false),
                    ..Default::default()
                },
            );
            cfg.general.browser.policy.block_private = false;
            cfg.general.browser.playwright_cli.action_timeout_secs = 17;
        }
        let before = config.read().await.general.browser.clone();

        let response = update(
            &config,
            json!({"patch": {"headless": false, "blocked_domains": ["example.com"]}}),
        )
        .await;
        assert!(response.is_success(), "{response:?}");

        let browser = &config.read().await.general.browser;
        assert_eq!(
            serde_json::to_value(&browser.profiles).unwrap(),
            serde_json::to_value(&before.profiles).unwrap()
        );
        assert!(!browser.profiles.contains_key("default"));
        assert!(!browser.profiles.contains_key("user"));
        assert_eq!(browser.policy.block_private, before.policy.block_private);
        assert_eq!(
            browser.playwright_cli.action_timeout_secs,
            before.playwright_cli.action_timeout_secs
        );
        assert!(!browser.playwright_cli.headless);
        assert_eq!(browser.policy.blocked_domains, ["example.com"]);
    }

    #[tokio::test]
    async fn patch_profile_selection_only_changes_the_selected_profile() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
        let config = make_config();
        config.write().await.general.browser.profiles.clear();

        let response = update(&config, json!({"patch": {"default_driver": "cdp"}})).await;
        assert!(response.is_success(), "{response:?}");
        {
            let cfg = config.read().await;
            let profiles = &cfg.general.browser.profiles;
            assert_eq!(profiles.len(), 1);
            assert_eq!(profiles["default"].driver, BrowserDriver::Cdp);
            assert!(!profiles.contains_key("user"));
        }

        let response = update(&config, json!({"patch": {"devtools_profile": "managed"}})).await;
        assert!(response.is_success(), "{response:?}");
        let browser = &config.read().await.general.browser;
        assert_eq!(browser.profiles.len(), 2);
        assert_eq!(browser.profiles["default"].driver, BrowserDriver::Cdp);
        assert_eq!(browser.profiles["user"].driver, BrowserDriver::Managed);
    }

    #[tokio::test]
    async fn independent_patches_preserve_explicit_false_and_empty_arrays() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
        let config = make_config();
        {
            let mut cfg = config.write().await;
            cfg.general.browser.policy.blocked_domains = vec!["blocked.example".into()];
            cfg.general.browser.policy.allowed_domains = vec!["allowed.example".into()];
        }
        let (timeout, policy) = tokio::join!(
            update(&config, json!({"patch": {"nav_timeout_secs": 43}})),
            update(
                &config,
                json!({"patch": {"block_secrets_in_url": false, "blocked_domains": []}, "idempotency_key": "policy-edit"})
            ),
        );
        assert!(timeout.is_success(), "{timeout:?}");
        assert!(policy.is_success(), "{policy:?}");
        let result = get(&config).await;
        assert_eq!(result["nav_timeout_secs"], json!(43));
        assert_eq!(result["block_secrets_in_url"], json!(false));
        assert_eq!(result["blocked_domains"], json!([]));
        assert_eq!(result["allowed_domains"], json!(["allowed.example"]));
    }

    #[tokio::test]
    async fn malformed_patches_are_refused_without_mutating_config() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
        let config = make_config();
        let before = serde_json::to_value(&config.read().await.general.browser).unwrap();
        let cases = [
            json!({"patch": {}}),
            json!({"patch": {"unknown": true}}),
            json!({"patch": null}),
            json!({"patch": {"headless": null}}),
            json!({"patch": {"headless": false}, "headless": true}),
            json!({"patch": {"headless": false}, "devtools_profile": "user"}),
        ];
        for params in cases {
            let response = update(&config, params.clone()).await;
            assert_eq!(
                response.error.as_ref().map(|error| error.code),
                Some(INVALID_PARAMS),
                "params must be refused: {params}"
            );
            assert_eq!(
                serde_json::to_value(&config.read().await.general.browser).unwrap(),
                before,
                "refused params must not mutate config: {params}"
            );
        }
    }

    #[tokio::test]
    async fn legacy_full_updates_keep_their_existing_timeout_semantics() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
        let config = make_config();
        let mut params = base_params();
        params["nav_timeout_secs"] = json!(0);
        params["action_timeout_secs"] = json!(0);
        let response = update(&config, params).await;
        assert!(response.is_success(), "{response:?}");
        assert_eq!(
            config
                .read()
                .await
                .general
                .browser
                .playwright_cli
                .nav_timeout_secs,
            0
        );
        assert_eq!(
            config
                .read()
                .await
                .general
                .browser
                .playwright_cli
                .action_timeout_secs,
            0
        );
    }

    #[tokio::test]
    async fn changed_patch_timeouts_enforce_their_inclusive_bounds() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = AlephHomeEnvGuard::acquire_and_set(home.path());
        let config = make_config();
        for (field, valid, invalid) in [
            ("nav_timeout_secs", [5, 300], &[0, 4, 301][..]),
            ("action_timeout_secs", [1, 60], &[0, 61][..]),
        ] {
            for value in valid {
                let response = update(&config, json!({"patch": {field: value}})).await;
                assert!(response.is_success(), "{field}={value}: {response:?}");
            }
            for value in invalid {
                let before = serde_json::to_value(&config.read().await.general.browser).unwrap();
                let response = update(&config, json!({"patch": {field: value}})).await;
                assert_eq!(response.error.unwrap().code, INVALID_PARAMS);
                assert_eq!(
                    serde_json::to_value(&config.read().await.general.browser).unwrap(),
                    before
                );
            }
        }
    }
}
