//! Desired Computer Use provider policy. Missing configuration stays enabled and cold.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ComputerUseConfig {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_revision: Option<String>,
}

impl Default for ComputerUseConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            provider_revision: None,
        }
    }
}

impl From<&ComputerUseConfig> for crate::gateway::desktop_capability::provider::ComputerUseIntent {
    fn from(config: &ComputerUseConfig) -> Self {
        Self {
            enabled: config.enabled,
            revision: config.provider_revision.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computer_use_live_apply_policy_defaults_and_roundtrip() {
        let config: ComputerUseConfig = toml::from_str("").unwrap();
        assert!(config.enabled);
        assert_eq!(config.provider_revision, None);
        let config: ComputerUseConfig =
            toml::from_str("enabled = false\nprovider_revision = 'registered'").unwrap();
        let intent = crate::gateway::desktop_capability::provider::ComputerUseIntent::from(&config);
        assert!(!intent.enabled);
        assert_eq!(intent.revision.as_deref(), Some("registered"));
        assert_eq!(
            toml::from_str::<ComputerUseConfig>(&toml::to_string(&config).unwrap()).unwrap(),
            config
        );
    }
}
