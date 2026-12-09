//! Usage facts shared by trace, reports, and session views.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderUsageFacts {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatched_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_model: Option<String>,
    pub cost: UsageCost,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageCost {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usd: Option<f64>,
    pub status: CostStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<CostSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_basis: Option<crate::providers::catalog::RateBasis>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostStatus {
    /// All non-zero components have a rate.
    Complete,
    /// The amount is a lower bound because at least one component lacks a rate.
    PartialMissingPrice,
    /// The amount is unavailable.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostSource {
    Provider,
    CoreEstimate,
    EstimatedNoCacheSplit,
}
