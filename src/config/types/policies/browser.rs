//! Lifecycle settings for the separately installed Browser provider.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct BrowserPolicyConfig {
    /// Allow authorized requests to start the provider on demand.
    pub enabled: bool,
    /// Select this exact signed provider revision when set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_revision: Option<String>,
}

impl Default for BrowserPolicyConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            provider_revision: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::types::policies::PoliciesConfig;

    #[test]
    fn legacy_policies_keep_browser_admitted_by_default() {
        let config: PoliciesConfig = toml::from_str("[terminal]\nenabled = false").unwrap();
        assert_eq!(config.browser, BrowserPolicyConfig::default());
        assert!(config.browser.enabled);
    }

    #[test]
    fn browser_policy_preserves_exact_revision_when_disabled() {
        let config: PoliciesConfig =
            toml::from_str("[browser]\nenabled = false\nprovider_revision = '0.2.1'").unwrap();
        assert!(!config.browser.enabled);
        assert_eq!(config.browser.provider_revision.as_deref(), Some("0.2.1"));
    }
}
