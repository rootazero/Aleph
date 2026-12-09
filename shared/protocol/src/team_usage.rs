//! Query and result types for the existing team usage interfaces.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TeamUsageMode {
    #[default]
    MemberHistory,
    TeamRuns,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TeamUsageQuery {
    pub team_id: String,
    /// Inclusive lower bound in Unix seconds.
    #[serde(default)]
    pub since: Option<i64>,
    /// Inclusive upper bound in Unix seconds.
    #[serde(default)]
    pub until: Option<i64>,
    #[serde(default)]
    pub mode: TeamUsageMode,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentUsageTotal {
    pub agent_id: String,
    pub call_count: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub reasoning_tokens: u64,
}

impl AgentUsageTotal {
    /// Legacy ratio across all member history, treating missing cache counts as zero.
    #[must_use]
    pub fn cache_hit_ratio(&self) -> Option<f64> {
        let prompt = self.input_tokens.saturating_add(self.cache_read_tokens);
        (prompt > 0).then(|| self.cache_read_tokens as f64 / prompt as f64)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct UsageTotal {
    pub call_count: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub reasoning_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_hit_ratio: Option<f64>,
    /// Prompt and generated tokens, with reasoning included in generated tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    /// Calls whose provider reported cache reads, including explicit zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_reported_calls: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<UsageCostTotal>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsageCostTotal {
    /// Subtotal of the calls with a known total or lower bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usd: Option<f64>,
    pub complete_calls: u64,
    pub partial_calls: u64,
    pub unpriced_calls: u64,
    #[serde(default, skip_serializing_if = "RateBasisCounts::is_empty")]
    pub rate_basis: RateBasisCounts,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct RateBasisCounts {
    pub direct: u64,
    pub configured: u64,
    pub vendor_inferred: u64,
}

impl RateBasisCounts {
    fn is_empty(&self) -> bool {
        self.direct == 0 && self.configured == 0 && self.vendor_inferred == 0
    }
}

impl UsageCostTotal {
    pub fn merge(&mut self, other: &Self) {
        if let Some(usd) = other.usd {
            self.usd = Some(self.usd.unwrap_or_default() + usd);
        }
        self.complete_calls = self.complete_calls.saturating_add(other.complete_calls);
        self.partial_calls = self.partial_calls.saturating_add(other.partial_calls);
        self.unpriced_calls = self.unpriced_calls.saturating_add(other.unpriced_calls);
        self.rate_basis.direct = self
            .rate_basis
            .direct
            .saturating_add(other.rate_basis.direct);
        self.rate_basis.configured = self
            .rate_basis
            .configured
            .saturating_add(other.rate_basis.configured);
        self.rate_basis.vendor_inferred = self
            .rate_basis
            .vendor_inferred
            .saturating_add(other.rate_basis.vendor_inferred);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ModelUsageTotal {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatched_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_model: Option<String>,
    pub totals: UsageTotal,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TeamUsageReport {
    pub team_id: String,
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub member_count: usize,
    pub total: UsageTotal,
    pub per_agent: Vec<AgentUsageTotal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<TeamUsageMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_model: Option<Vec<ModelUsageTotal>>,
}
