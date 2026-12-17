//! Account-scoped reasoning preference and session override.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThinkingRead {
    #[serde(default)]
    pub session_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_override: Option<ThinkingModel>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ThinkingModel {
    Qualified { provider: String, model: String },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThinkingWrite {
    pub session_key: String,
    pub revision: String,
    pub model_key: String,
    pub operation: ThinkingOperation,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingOperation {
    SetSession(String),
    /// Compatibility spellings accepted only for `/think`.
    LegacySession(String),
    ClearSession,
    SaveDefault(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThinkingView {
    pub choices: Vec<String>,
    /// Accepted `/think` arguments for this target. Writes still validate independently.
    #[serde(default)]
    pub legacy_choices: Vec<String>,
    pub requested: String,
    pub effective: Option<String>,
    pub source: String,
    pub default_level: Option<String>,
    pub reason: Option<String>,
    pub can_save: bool,
    /// A preview has no writable session until creation and re-read.
    pub revision: Option<String>,
    pub model_key: String,
    /// Explicit budget protocols only, keyed by canonical choice.
    #[serde(default)]
    pub budgets: BTreeMap<String, u32>,
}
