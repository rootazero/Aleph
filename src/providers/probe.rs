//! Lightweight provider connectivity probe — single source of truth.
//!
//! "Can this provider answer a ping?" is asked from several faces, and every
//! one of them calls this one function, so the probe semantics (create
//! provider → one-shot ping → latency) never drift between surfaces.
//!
//! This doc deliberately does *not* list the callers: the previous list said
//! "two places" and was falsified the day the background health prober became
//! the third, without anyone noticing that the file which *owns* the fact had
//! gone stale. The census is `grep -rn probe_provider_bounded src/`.
//!
//! Lives in the providers domain (not the gateway) so the dependency
//! direction stays `gateway → providers` / `diagnostics → providers` (P1) —
//! core modules never reach into gateway handler internals.

use std::time::Duration;

use crate::config::ProviderConfig;
use crate::providers::adapter::RequestPayload;
use crate::providers::message::UnifiedMessage;

/// Per-provider probe deadline. It is applied inside
/// [`probe_provider_bounded`], which is the only way to reach `probe_provider`
/// from outside this module — so every call site inherits it by construction
/// and no list of call sites has to be kept correct here. A hung endpoint must
/// not stall any of them.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Result of one connectivity probe. The gateway maps this onto its
/// wire-stable `TestResult`; diagnostics folds it into `Finding`s.
#[derive(Debug, Clone)]
pub struct ProbeOutcome {
    pub success: bool,
    pub error: Option<String>,
    pub latency_ms: Option<u64>,
}

/// Vault key under which a provider's API key is stored (`ai:<name>`).
/// Shared by the gateway handlers and the diagnostics connectivity check so
/// the key scheme has exactly one definition.
#[must_use]
pub fn provider_vault_key(provider_name: &str) -> String {
    format!("ai:{provider_name}")
}

/// Whether a connectivity sweep should dial this provider at all.
///
/// This module already owned "can it answer a ping"; it did not own "should we
/// even ask", and that one step earlier was answered twice with two different
/// answers. `providers/connectivity` honoured the preset's
/// `supports_health_check` opt-out; `providers.healthcheck` did not, so the six
/// presets that opt out — OAuth-only endpoints and per-deployment hosts that
/// 404 or rate-limit a `/models` probe — came back from the RPC as hard
/// `unreachable` failures while the doctor check reported them, correctly, as
/// not applicable. Neither face was reading the other, and both had tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeDisposition {
    /// Dial it.
    Probe,
    /// The operator turned this provider off.
    Disabled,
    /// The preset declares that a `/models` probe cannot answer for it, so a
    /// failure here would say nothing about the credential.
    Unsupported,
}

/// Does this provider's endpoint publish a model listing Aleph can read?
///
/// One bit, asked in four places, previously spelled out in three of them:
/// [`probe_disposition`] here, `discovery::refresh_configured_models` at the leaf, and
/// `CatalogEntry::discoverable` on the wire — each writing
/// `preset.supports_health_check` out by hand. The fourth asker,
/// `handle_models_refresh`, wanted it for *ordering* (see there) and had no
/// function to call.
///
/// Naming it is the point. `supports_health_check` is what the preset table
/// calls the field, and it reads like a claim about liveness probing; what it
/// actually says is "this endpoint answers `GET {base_url}/models`", which is
/// why the same bit decides whether a picker draws a refresh button. Three
/// hand-copies of a predicate whose name argues for a different meaning is how
/// one of them ends up inverted.
///
/// A provider with no preset (a custom relay) lists: the opt-out is a statement
/// a preset makes about its own endpoint, and absence of a preset is not that
/// statement.
#[must_use]
pub fn supports_model_listing(provider_name: &str) -> bool {
    crate::providers::presets::get_preset(provider_name).is_none_or(|p| p.supports_health_check)
}

/// Decide [`ProbeDisposition`] for one configured provider.
///
/// The operator's switch outranks the endpoint's capability: reporting
/// "disabled" for a provider the operator turned off is the answer they can act
/// on, even when a probe could not have run anyway.
#[must_use]
pub fn probe_disposition(provider_name: &str, enabled: bool) -> ProbeDisposition {
    if !enabled {
        return ProbeDisposition::Disabled;
    }
    if !supports_model_listing(provider_name) {
        return ProbeDisposition::Unsupported;
    }
    ProbeDisposition::Probe
}

/// Probe a single provider with a lightweight `ping` round-trip and measure
/// latency. Takes a fully-resolved [`ProviderConfig`] (`api_key` already
/// injected from the vault). Read-only: never mutates config or health state.
///
/// Private on purpose: the unbounded probe is not an option any caller gets to
/// pick, so [`PROBE_TIMEOUT`] cannot be opted out of. It had no callers outside
/// this module while it was `pub`; the visibility now says so.
async fn probe_provider(label: &str, provider_config: ProviderConfig) -> ProbeOutcome {
    let provider = match crate::providers::create_provider(label, provider_config) {
        Ok(p) => p,
        Err(e) => {
            return ProbeOutcome {
                success: false,
                error: Some(format!("Failed to create provider: {e}")),
                latency_ms: None,
            };
        }
    };

    let start = std::time::Instant::now();
    let ping_msgs = [UnifiedMessage::user("ping")];
    match provider
        .process(RequestPayload::new(&ping_msgs).with_system(Some("Reply with 'pong'")))
        .await
    {
        Ok(_) => ProbeOutcome {
            success: true,
            error: None,
            latency_ms: Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        },
        Err(e) => ProbeOutcome {
            success: false,
            error: Some(format!("{e}")),
            latency_ms: Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        },
    }
}

/// `probe_provider` wrapped in the shared [`PROBE_TIMEOUT`] deadline.
///
/// A timeout is reported as an ordinary failed probe (clear `error`, no
/// latency) so callers need no `tokio::time::timeout` boilerplate of their
/// own — and this is the only exported way in, so "every surface is bounded"
/// is a property of the module, not a convention callers have to remember.
pub async fn probe_provider_bounded(label: &str, provider_config: ProviderConfig) -> ProbeOutcome {
    match tokio::time::timeout(PROBE_TIMEOUT, probe_provider(label, provider_config)).await {
        Ok(outcome) => outcome,
        Err(_) => ProbeOutcome {
            success: false,
            error: Some(format!(
                "probe timed out after {}s",
                PROBE_TIMEOUT.as_secs()
            )),
            latency_ms: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bounded_probe_reports_provider_creation_failure() {
        // An unknown provider label fails inside `create_provider` — long
        // before any network I/O — so this exercises the bounded wrapper's
        // pass-through path without depending on the network.
        let outcome = probe_provider_bounded(
            "no-such-provider",
            ProviderConfig::test_config("test-model"),
        )
        .await;
        assert!(!outcome.success);
        assert!(outcome.error.is_some());
    }

    #[test]
    fn shared_timeout_is_ten_seconds() {
        assert_eq!(PROBE_TIMEOUT, Duration::from_secs(10));
    }

    #[test]
    fn the_operator_switch_outranks_everything() {
        assert_eq!(
            probe_disposition("openai", false),
            ProbeDisposition::Disabled
        );
        // Even for a preset that could not be probed anyway: the operator's
        // own answer is the one to report back.
        assert_eq!(
            probe_disposition("chatgpt", false),
            ProbeDisposition::Disabled
        );
    }

    /// The bit that used to be read on one face and not the other.
    #[test]
    fn a_preset_that_opts_out_of_probing_is_not_dialled() {
        for name in crate::providers::presets::canonical_profiles()
            .iter()
            .filter(|(_, p)| !p.supports_health_check)
            .map(|(name, _)| *name)
        {
            assert_eq!(
                probe_disposition(name, true),
                ProbeDisposition::Unsupported,
                "{name} declares no /models endpoint, so a probe can only fail"
            );
        }
    }

    #[test]
    fn a_provider_with_no_preset_is_probeable() {
        // The opt-out is a statement a preset makes about its own endpoint.
        // Absence of a preset is not that statement, and a custom relay is
        // OpenAI-compatible by construction.
        assert_eq!(
            probe_disposition("some-custom-relay", true),
            ProbeDisposition::Probe
        );
        assert_eq!(probe_disposition("openai", true), ProbeDisposition::Probe);
    }
}

#[cfg(test)]
#[test]
fn first_ai_connect_verified_snapshot() {
    use crate::providers::ProviderResponse;
    let mut reply = ProviderResponse::text_only("OK".into());
    assert_eq!(first_ai_reply(&reply), Ok(false));
    reply.tool_calls.push(
        serde_json::from_value(
            serde_json::json!({"name":"verify_connection","id":"1","arguments":{"ok":true}}),
        )
        .unwrap(),
    );
    assert_eq!(first_ai_reply(&reply), Ok(true));
    reply.tool_calls[0].arguments = serde_json::json!({"ok":"true"});
    reply.text = None;
    assert_eq!(first_ai_reply(&reply), Err("model"));
}

fn first_ai_reply(reply: &crate::providers::ProviderResponse) -> Result<bool, &'static str> {
    if reply.provider_error.is_some() {
        return Err("connection");
    }
    if let [call] = reply.tool_calls.as_slice() {
        if call.name == "verify_connection"
            && call.arguments == serde_json::json!({"ok":true})
            && reply.truncated_tool_call.is_none()
        {
            return Ok(true);
        }
    }
    if reply.text.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        Ok(false)
    } else {
        Err("model")
    }
}

fn probe_error(error: crate::error::AlephError) -> &'static str {
    use crate::error::AlephError;
    let text = error.to_string().to_ascii_lowercase();
    if [
        "insufficient_quota",
        "quota exceeded",
        "insufficient balance",
        "billing_hard_limit_reached",
    ]
    .iter()
    .any(|s| text.contains(s))
    {
        return "quota";
    }
    match error {
        AlephError::AuthenticationError { .. } => "credentials",
        AlephError::Timeout { .. } => "timeout",
        _ if text.contains("model_not_found") || text.contains("model not found") => "model",
        _ if text.contains("invalid_api_key") || text.contains("401 unauthorized") => "credentials",
        _ => "connection",
    }
}

/// The synthetic call is inspected only. It is never dispatched to the tool registry.
pub(crate) async fn verify_first_ai(
    provider: &dyn crate::providers::AiProvider,
    model: &str,
) -> Result<bool, &'static str> {
    use aleph_slot_api::metadata::{ToolCategory, ToolDefinition};
    let tools = [ToolDefinition::new(
        "verify_connection",
        "Confirm the connection",
        serde_json::json!({"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"],"additionalProperties":false}),
        ToolCategory::Builtin,
    )];
    let messages = [UnifiedMessage::user(
        "Call verify_connection with ok=true. If tools are unavailable, reply OK.",
    )];
    let mut request = RequestPayload::new(&messages).with_model(Some(model.to_owned()));
    request.tools = Some(&tools);
    let reply = tokio::time::timeout(Duration::from_secs(60), provider.process(request))
        .await
        .map_err(|_| "timeout")?
        .map_err(probe_error)?;
    first_ai_reply(&reply)
}
