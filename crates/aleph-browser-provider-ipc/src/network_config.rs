use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Configuration for SSRF protection policy.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SsrfConfig {
    /// Block requests to private/loopback networks (default: true).
    #[serde(default = "default_true")]
    pub block_private: bool,

    /// Glob patterns of domains to block (e.g. "*.malware.com", "evil.org").
    #[serde(default)]
    pub blocked_domains: Vec<String>,

    /// If non-empty, only these domains (glob patterns) are allowed (whitelist mode).
    #[serde(default)]
    pub allowed_domains: Vec<String>,

    /// Block navigation to URLs that embed a credential (API key, bearer token,
    /// private key) to prevent secret exfiltration via the URL (default: true).
    /// Orthogonal to SSRF: SSRF guards the destination host, this guards the
    /// URL's content. Enforced only on agent-initiated navigation targets.
    #[serde(default = "default_true")]
    pub block_secrets_in_url: bool,

    /// Block form input (type/fill/select/dialog prompt text) that embeds a
    /// credential to prevent secret exfiltration via a form field on an
    /// otherwise policy-allowed host (default: true). Guards secrets going OUT
    /// via form input — symmetric to [`Self::block_secrets_in_url`], which
    /// guards secrets going OUT via the navigation URL.
    #[serde(default = "default_true")]
    pub block_secrets_in_input: bool,

    /// Redact embedded credentials (API keys, bearer tokens, private keys,
    /// bank/ID numbers) from page-derived text — accessibility snapshots,
    /// console output, network logs, JS-eval results — before it is returned to
    /// the LLM (default: true). Symmetric to [`Self::block_secrets_in_url`]:
    /// that guards the navigation *target* (secrets going OUT via the URL);
    /// this guards page-content *egress* (secrets coming back from the page into
    /// the model context, long-term memory, and provider requests). Set to
    /// `false` for trusted self-hosted pages where the agent legitimately needs
    /// to read credential-shaped values verbatim.
    #[serde(default = "default_true")]
    pub redact_secrets_in_content: bool,
}

pub(super) const fn default_true() -> bool {
    true
}

impl Default for SsrfConfig {
    fn default() -> Self {
        Self {
            block_private: true,
            blocked_domains: Vec::new(),
            allowed_domains: Vec::new(),
            block_secrets_in_url: true,
            block_secrets_in_input: true,
            redact_secrets_in_content: true,
        }
    }
}
