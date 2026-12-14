//! Policy configuration types for mechanism-policy separation
//!
//! This module implements the Linux philosophy of "Separate mechanism from policy"
//! by extracting configurable behavioral parameters from mechanism code.
//!
//! All policies have sensible defaults for backward compatibility - existing
//! configurations without a `[policies]` section will work unchanged.
//!
//! # Example Configuration
//!
//! ```toml
//! [policies]
//!
//! [policies.tool_safety]
//! high_risk_keywords = ["delete", "remove", "drop", "shell"]
//! builtin_fallback = "readonly"
//!
//! [policies.intent]
//! confidence_threshold = 0.75
//! timeout_ms = 2500
//!
//! [policies.memory.compression]
//! turn_threshold = 15
//! ```

pub mod browser;
pub mod capability_constraints;
pub mod computer_use;
pub mod exec_tier;
pub mod memory;
pub mod metrics;
pub mod session_mode;
pub mod spend;
pub mod terminal;
pub mod tool_permissions;
pub mod web_fetch;

pub use exec_tier::{
    builtin_tiers, effective_permission, session_tiers, DeclaredFacts, ExecTier, ToolFacts,
    EXEC_TIER_SESSION_KEY,
};
pub(crate) use exec_tier::{permission_decision, PermissionDecision, PermissionSource};
// `pub(crate)`, not `pub`: `PLAN_REACHABLE_TOOLS` is a crate-internal
// derivation source (the side-question floor reads it), not part of this
// module's external surface — see its doc comment in `exec_tier.rs`.
pub use browser::BrowserPolicyConfig;
pub use computer_use::ComputerUseConfig;
pub(crate) use exec_tier::PLAN_REACHABLE_TOOLS;
pub use memory::{CompressionPolicy, MemoryPolicies};
pub use metrics::MetricsPolicy;
pub use session_mode::{builtin_modes, ModeChoice, SessionMode, MODE_SESSION_KEY};
pub use spend::{SpendPeriod, SpendPolicy};
pub use terminal::TerminalConfig;
pub use tool_permissions::{PanelIngress, PanelIngressPolicies, ToolPermissionsConfig};
pub use web_fetch::{Crawl4aiConfig, WebFetchPolicy};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One selectable position of a session dial, as offered to a user surface
/// (Panel / CLI / bot).
///
/// Core owns the dial's IDENTITY — which ids exist and in what order — because
/// every surface has to offer the same choices with the same meaning (R6). It
/// does NOT own the COPY: a label is presentation and has to follow the
/// reader's locale, so a surface that cannot author its own words is
/// structurally unable to be localized (R4). Ship ids; let the surface write
/// the sentence.
///
/// One type for all five dials rather than one struct per dial: the third and
/// fourth copies (thinking depth, memory mode) are what made the duplication
/// worth removing, and a shared shape means the Panel decodes every dial with
/// the same `{ id }` reader.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct DialPreset {
    /// Canonical id — the value that goes on the wire and into session
    /// metadata.
    pub id: &'static str,
}

/// Turns a cold `/btw` side seed carries when
/// [`PoliciesConfig::btw_fork_turns`] is unset.
///
/// Named rather than spelled twice: the field's own doc states the default,
/// and a doc that repeats a literal is a second statement of one fact that
/// nothing keeps in step.
pub const DEFAULT_BTW_FORK_TURNS: usize = 10;

/// Root policies configuration
///
/// Aggregates all policy types. All fields are optional with defaults,
/// ensuring backward compatibility with existing configs that don't
/// have a `[policies]` section.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct PoliciesConfig {
    /// Memory module policies (compression + retrieval)
    #[serde(default)]
    pub memory: MemoryPolicies,

    /// Web fetch policy
    #[serde(default)]
    pub web_fetch: WebFetchPolicy,

    /// Performance metrics policy
    #[serde(default)]
    pub metrics: MetricsPolicy,

    /// Execution permission tier (Ask / Auto / Full).
    ///
    /// The user-facing dial. Projects onto `tool_permissions` at run time;
    /// explicit `tool_permissions` entries win over the tier's preset.
    #[serde(default)]
    pub exec_tier: ExecTier,

    /// Default choice for sessions without an override. Independent of approvals.
    #[serde(default)]
    pub mode: ModeChoice,

    /// LLM risk triage in front of human approval prompts (codex Guardian
    /// port, escalate-don't-deny variant): actions the judge finds clearly
    /// safe (low risk) auto-approve without interrupting the human;
    /// everything else — including judge errors and timeouts — still reaches
    /// the human exactly as before. Off by default; needs a configured
    /// default provider.
    #[serde(default)]
    pub guardian_review: bool,

    /// Tool permission levels (Allow / Ask / Deny)
    #[serde(default)]
    pub tool_permissions: ToolPermissionsConfig,

    /// Optional additional policy for each authenticated Panel transport.
    #[serde(default, skip_serializing_if = "PanelIngressPolicies::is_empty")]
    pub panel_ingress: PanelIngressPolicies,

    /// Process-local revisions, advanced under the same write lock as the policy.
    #[serde(skip)]
    #[doc(hidden)]
    pub shell_epochs: [u64; 2],

    /// Source-owned capability restrictions; applied at startup, not hot-reloaded.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub capability_constraints: capability_constraints::CapabilityConstraintsConfig,

    /// Per-principal and machine-total USD spend ceilings.
    ///
    /// Absent ⇒ disabled.
    #[serde(default)]
    pub spend: SpendPolicy,

    /// Embedded terminal (`pty.*`) session-grained switch, live scrollback
    /// ceiling, and session cap. See [`TerminalConfig`] for per-field
    /// liveness.
    #[serde(default)]
    pub terminal: TerminalConfig,
    /// Desired native Computer Use provider intent, reconciled live.
    #[serde(default)]
    pub computer_use: ComputerUseConfig,

    /// Browser provider admission and signed revision selection.
    #[serde(default)]
    pub browser: BrowserPolicyConfig,

    /// How many complete main-session turns a COLD `/btw` side seed carries.
    /// Unset = [`DEFAULT_BTW_FORK_TURNS`]. `0` carries nothing — a side thread
    /// that starts empty on purpose.
    ///
    /// Bounded on purpose. The side session's key is deterministic, so it
    /// persists and its seed is paid once — but that once is a full-price
    /// prefix write against a main conversation that may be hundreds of
    /// thousands of tokens long, and a side question is meant to be the cheap
    /// way to ask something. The cap buys recency, which is what a side
    /// question almost always needs, at a price that does not scale with how
    /// long the main conversation has been running.
    ///
    /// Bounds the cold seed only. Once the side session has a cursor, each
    /// later question carries whatever settled since — naturally small, and
    /// clamping it would drop the MIDDLE of the conversation rather than its
    /// head, which nothing announces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub btw_fork_turns: Option<usize>,
}

impl PoliciesConfig {
    pub(crate) fn shell_epoch(&self, ingress: PanelIngress) -> u64 {
        self.shell_epochs[ingress as usize]
    }

    pub(crate) fn inherit_shell_epochs(&mut self, previous: &Self) {
        let global_changed = self.exec_tier != previous.exec_tier
            || self.tool_permissions != previous.tool_permissions;
        for key in [PanelIngress::DesktopIpc, PanelIngress::GatewayPanel] {
            let changed =
                global_changed || self.panel_ingress.get(key) != previous.panel_ingress.get(key);
            self.shell_epochs[key as usize] = previous
                .shell_epoch(key)
                .checked_add(u64::from(changed))
                .expect("Shell policy revision exhausted");
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shell_policy_generation_tracks_replacement_and_restoration() {
        use super::{
            PanelIngress::{DesktopIpc, GatewayPanel},
            PoliciesConfig,
        };
        let initial = PoliciesConfig::default();
        let mut next = initial.clone();
        next.panel_ingress.desktop_ipc = Some(Default::default());
        next.inherit_shell_epochs(&initial);
        let mut restored = initial.clone();
        restored.inherit_shell_epochs(&next);
        assert!(restored.shell_epoch(DesktopIpc) > next.shell_epoch(DesktopIpc));
        assert!(next.shell_epoch(DesktopIpc) > initial.shell_epoch(DesktopIpc));
        assert_eq!(
            restored.shell_epoch(GatewayPanel),
            initial.shell_epoch(GatewayPanel)
        );
        let mut changed = initial.clone();
        changed.tool_permissions.default = crate::extension::PermissionAction::Deny;
        changed.inherit_shell_epochs(&restored);
        for origin in [DesktopIpc, GatewayPanel] {
            assert!(changed.shell_epoch(origin) > restored.shell_epoch(origin));
        }
        assert!(serde_json::to_value(&changed)
            .unwrap()
            .get("shell_epochs")
            .is_none());
    }

    #[test]
    fn shell_policy_same_label_different_origin() {
        use super::{PanelIngress, PoliciesConfig};
        use crate::extension::PermissionAction::{Allow, Deny};
        let cfg: PoliciesConfig = serde_json::from_value(serde_json::json!({
            "panel_ingress": {"gateway_panel": {"overrides": {"bash": "deny"}}}
        }))
        .unwrap();
        let decide = |origin| {
            cfg.panel_ingress
                .merge_into(cfg.tool_permissions.clone(), origin)
                .resolve("bash")
        };
        assert_eq!(decide(PanelIngress::DesktopIpc), Allow);
        assert_eq!(decide(PanelIngress::GatewayPanel), Deny);
        assert!(serde_json::from_value::<PoliciesConfig>(serde_json::json!({
            "panel_ingress": {"gui:chat": {}}
        }))
        .is_err());
        assert!(serde_json::to_value(PoliciesConfig::default())
            .unwrap()
            .get("panel_ingress")
            .is_none());
    }

    use super::*;

    #[test]
    fn test_empty_policies_uses_defaults() {
        let config: PoliciesConfig = toml::from_str("").unwrap();

        assert_eq!(config.memory.compression.turn_threshold, 20);
        assert_eq!(config.metrics.warning_multiplier, 2.0);
    }

    #[test]
    fn test_partial_policies_config() {
        let config: PoliciesConfig = toml::from_str("").unwrap();

        // Defaults for unspecified policies
        assert_eq!(config.memory.compression.turn_threshold, 20);
    }

    #[test]
    fn test_full_policies_config() {
        let toml = r#"
            [memory.compression]
            turn_threshold = 30

            [web_fetch]
            max_content_length = 50000
            user_agent = "TestBot/1.0"

            [metrics]
            warning_multiplier = 3.0
        "#;
        let config: PoliciesConfig = toml::from_str(toml).unwrap();

        // Verify all specified values
        assert_eq!(config.memory.compression.turn_threshold, 30);
        assert_eq!(config.web_fetch.max_content_length, 50000);
        assert_eq!(config.metrics.warning_multiplier, 3.0);
    }

    #[test]
    fn test_serialization_roundtrip() {
        let config = PoliciesConfig::default();
        let toml_str = toml::to_string(&config).unwrap();
        let parsed: PoliciesConfig = toml::from_str(&toml_str).unwrap();

        assert_eq!(
            config.metrics.warning_multiplier,
            parsed.metrics.warning_multiplier
        );
    }
}
