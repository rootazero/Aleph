//! Administrator capability activation requests shared by Core and its clients.

use serde::{Deserialize, Serialize};

pub const LIST_METHOD: &str = "capabilities.settings.list";
pub const SET_METHOD: &str = "capabilities.settings.set";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilitySetting {
    pub id: String,
    pub kind: String,
    pub category: String,
    pub label: String,
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub aliases: Vec<String>,
    pub configured_enabled: bool,
    pub effective_enabled: bool,
    pub runtime_state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    pub editable: bool,
    pub revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub param_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<CapabilityGroupMember>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityGroupMember {
    pub id: String,
    pub native_enabled: bool,
    pub effective_enabled: bool,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilitySettingsList {
    pub items: Vec<CapabilitySetting>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetCapabilitySetting {
    pub id: String,
    pub enabled: bool,
    pub revision: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilitySettingOutcome {
    Applied,
    RestartRequired,
    ApplyFailed,
    Unchanged,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilitySettingReceipt {
    pub item: CapabilitySetting,
    pub outcome: CapabilitySettingOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}
