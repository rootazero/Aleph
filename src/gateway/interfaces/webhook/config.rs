//! Generic Webhook Channel Configuration
//!
//! Configuration types for the bidirectional HTTP webhook integration.
//! Any system that can POST JSON and receive POST JSON can integrate
//! with Aleph through this channel.

use serde::{Deserialize, Serialize};
use std::fmt;

fn default_path() -> String {
    "/webhook/generic".to_string()
}

/// Generic webhook channel configuration
#[derive(Clone, Serialize, Deserialize)]
pub struct WebhookChannelConfig {
    /// HMAC-SHA256 secret for signature verification (inbound + outbound)
    #[serde(default)]
    pub secret: String,

    /// URL to POST outbound messages to
    #[serde(default)]
    pub callback_url: String,

    /// URL path to receive inbound webhooks on. Must be under `/webhook/`
    /// (default: `/webhook/generic`) — that prefix is the single route all
    /// channel webhook traffic enters through.
    #[serde(default = "default_path")]
    pub path: String,

    /// List of allowed `sender_ids` (empty = all allowed)
    #[serde(default)]
    pub allowed_senders: Vec<String>,
}

impl fmt::Debug for WebhookChannelConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookChannelConfig")
            .field("secret", &"[REDACTED]")
            .field("callback_url", &self.callback_url)
            .field("path", &self.path)
            .field("allowed_senders", &self.allowed_senders)
            .finish()
    }
}

impl Default for WebhookChannelConfig {
    fn default() -> Self {
        Self {
            secret: String::new(),
            callback_url: String::new(),
            path: default_path(),
            allowed_senders: Vec::new(),
        }
    }
}

impl WebhookChannelConfig {
    /// Validate configuration
    pub fn validate(&self) -> Result<(), String> {
        if self.secret.is_empty() {
            return Err("secret is required".to_string());
        }
        if self.callback_url.is_empty() {
            return Err("callback_url is required".to_string());
        }
        // All channel webhook traffic enters through one constant route,
        // `{WEBHOOK_ROUTE_PREFIX}/{{*rest}}`, so a path outside that prefix is
        // unreachable. Reject it here rather than warn at mount time: a channel
        // that starts, reports Connected, and cannot receive is the failure
        // shape this whole subsystem was rewired to remove.
        if !crate::gateway::webhook_receiver::is_mountable_path(&self.path) {
            return Err(format!(
                "path must be \"{}/<name>\" (got {:?})",
                crate::gateway::webhook_receiver::WEBHOOK_ROUTE_PREFIX,
                self.path
            ));
        }
        Ok(())
    }

    /// Check if a `sender_id` is allowed
    #[must_use]
    pub fn is_sender_allowed(&self, sender_id: &str) -> bool {
        if self.allowed_senders.is_empty() {
            true
        } else {
            self.allowed_senders.iter().any(|s| s == sender_id)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let config = WebhookChannelConfig::default();
        assert!(config.secret.is_empty());
        assert!(config.callback_url.is_empty());
        assert_eq!(config.path, "/webhook/generic");
        assert!(config.allowed_senders.is_empty());
    }

    #[test]
    fn test_validate_empty_secret() {
        let config = WebhookChannelConfig::default();
        let err = config.validate().unwrap_err();
        assert_eq!(err, "secret is required");
    }

    #[test]
    fn test_validate_empty_callback_url() {
        let config = WebhookChannelConfig {
            secret: "my-secret".to_string(),
            callback_url: String::new(),
            ..Default::default()
        };
        let err = config.validate().unwrap_err();
        assert_eq!(err, "callback_url is required");
    }

    #[test]
    fn test_validate_bad_path() {
        let config = WebhookChannelConfig {
            secret: "my-secret".to_string(),
            callback_url: "https://example.com/callback".to_string(),
            path: "no-leading-slash".to_string(),
            ..Default::default()
        };
        let err = config.validate().unwrap_err();
        assert!(
            err.contains("/"),
            "Error should mention '/' requirement: {}",
            err
        );
    }

    #[test]
    fn test_validate_valid_config() {
        let config = WebhookChannelConfig {
            secret: "my-secret".to_string(),
            callback_url: "https://example.com/callback".to_string(),
            ..Default::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_validate_valid_custom_path() {
        let config = WebhookChannelConfig {
            secret: "my-secret".to_string(),
            callback_url: "https://example.com/callback".to_string(),
            path: "/webhook/my/custom/path".to_string(),
            ..Default::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_sender_allowed_empty_list() {
        let config = WebhookChannelConfig::default();
        assert!(config.is_sender_allowed("anyone"));
        assert!(config.is_sender_allowed("user-123"));
    }

    #[test]
    fn test_sender_allowed_with_list() {
        let config = WebhookChannelConfig {
            allowed_senders: vec!["user-123".to_string(), "user-456".to_string()],
            ..Default::default()
        };
        assert!(config.is_sender_allowed("user-123"));
        assert!(config.is_sender_allowed("user-456"));
        assert!(!config.is_sender_allowed("user-789"));
    }

    #[test]
    fn test_serde_roundtrip() {
        let config = WebhookChannelConfig {
            secret: "test-secret".to_string(),
            callback_url: "https://example.com/cb".to_string(),
            path: "/webhook/custom".to_string(),
            allowed_senders: vec!["user-1".to_string()],
        };

        let json = serde_json::to_string(&config).unwrap();
        let deserialized: WebhookChannelConfig = serde_json::from_str(&json).unwrap();

        assert_eq!(deserialized.secret, config.secret);
        assert_eq!(deserialized.callback_url, config.callback_url);
        assert_eq!(deserialized.path, config.path);
        assert_eq!(deserialized.allowed_senders, config.allowed_senders);
    }

    #[test]
    fn test_serde_defaults() {
        let json = r#"{"secret": "s", "callback_url": "https://x.com/cb"}"#;
        let config: WebhookChannelConfig = serde_json::from_str(json).unwrap();

        assert_eq!(config.path, "/webhook/generic");
        assert!(config.allowed_senders.is_empty());
    }

    #[test]
    fn test_serde_with_all_fields() {
        let json = r#"{
            "secret": "my-secret",
            "callback_url": "https://example.com/callback",
            "path": "/webhook/myapp",
            "allowed_senders": ["alice", "bob"]
        }"#;
        let config: WebhookChannelConfig = serde_json::from_str(json).unwrap();

        assert_eq!(config.secret, "my-secret");
        assert_eq!(config.callback_url, "https://example.com/callback");
        assert_eq!(config.path, "/webhook/myapp");
        assert_eq!(config.allowed_senders, vec!["alice", "bob"]);
    }

    #[test]
    fn validate_requires_the_shared_webhook_prefix() {
        // A path outside the prefix cannot be reached behind the single
        // `/webhook/{*rest}` route. Failing `start()` here is the honest
        // outcome: accepting it would give back a channel that reports
        // Connected and is deaf — the exact shape this work removes.
        let base = WebhookChannelConfig {
            secret: "s".to_string(),
            callback_url: "http://127.0.0.1:1/cb".to_string(),
            path: String::new(),
            allowed_senders: vec![],
        };

        for bad in ["/settings", "/", "webhook/generic", "/webhook", "/webhook/"] {
            let cfg = WebhookChannelConfig {
                path: bad.to_string(),
                ..base.clone()
            };
            let err = cfg
                .validate()
                .expect_err(&format!("{bad} must be rejected"));
            assert!(
                err.contains("/webhook/"),
                "the error must name the required prefix, got: {err}"
            );
        }

        // The default and any sub-path under the prefix are fine.
        assert!(WebhookChannelConfig {
            path: "/webhook/generic".to_string(),
            ..base.clone()
        }
        .validate()
        .is_ok());
        assert!(WebhookChannelConfig {
            path: "/webhook/team/alerts".to_string(),
            ..base
        }
        .validate()
        .is_ok());
    }
}
