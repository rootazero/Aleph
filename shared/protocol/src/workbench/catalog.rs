//! Closed, declarative surface format. No component carries executable code or source rows.
use super::{ResourceKey, ResourceKind, Revision};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Serialize)]
pub struct ActionPreview {
    pub button_id: String,
    pub revision: Revision,
    pub action: PreviewAction,
    pub recipient: String,
    pub fields: BTreeMap<String, String>,
    pub subject: String,
    pub project: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewAction {
    SaveInputs,
    SendToChat,
}

pub const CATALOG_VERSION: u32 = 1;
pub const COMPOSITION_VERSION: u32 = 2;
pub const MAX_COMPONENTS: usize = 256;
pub const MAX_DEPTH: usize = 8;

pub fn can_present_catalog(version: u32, v1: bool, v2: bool) -> bool {
    v1 && (version == CATALOG_VERSION || (version == COMPOSITION_VERSION && v2))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Surface {
    #[schemars(range(min = 1, max = 1))]
    pub catalog_version: u32,
    #[serde(rename = "surface_kind")]
    pub kind: SurfaceKind,
    #[schemars(length(max = 256))]
    pub layout: Vec<Placement>,
    #[schemars(length(max = 256))]
    pub components: Vec<Component>,
    pub inputs: BTreeMap<String, String>,
    #[schemars(length(max = 256))]
    pub references: Vec<Reference>,
    pub complete: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceKind {
    Form,
    Dashboard,
}

/// Ordered siblings, with a missing parent identifying a root. Depth is at most eight.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Component {
    Text {
        id: String,
        text: String,
    },
    Table {
        id: String,
        reference: String,
    },
    Chart {
        id: String,
        reference: String,
    },
    DesignSelection {
        id: String,
        options: Vec<String>,
    },
    Input {
        id: String,
        label: String,
    },
    Button {
        id: String,
        label: String,
        action: Action,
    },
}
impl Component {
    pub fn id(&self) -> &str {
        match self {
            Self::Text { id, .. }
            | Self::Table { id, .. }
            | Self::Chart { id, .. }
            | Self::DesignSelection { id, .. }
            | Self::Input { id, .. }
            | Self::Button { id, .. } => id,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    SaveInputs { fields: Vec<String> },
    SendToChat { fields: Vec<String> },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub id: String,
    pub key: SourceKey,
    pub revision: Revision,
    /// Populated only by a fresh Core read. Never part of a stored reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub available: Option<bool>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceKey {
    pub session: String,
    pub kind: SourceKind,
    pub id: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Sheet,
    Simulation,
}
impl SourceKey {
    pub fn resource(&self) -> ResourceKey {
        ResourceKey {
            session: self.session.clone(),
            id: self.id.clone(),
            kind: match self.kind {
                SourceKind::Sheet => ResourceKind::Sheet,
                SourceKind::Simulation => ResourceKind::Simulation,
            },
        }
    }
}
impl Surface {
    /// Static candidates only. Core must still authorize each use.
    pub fn enabled_actions(&self) -> impl Iterator<Item = &Action> {
        let ready = can_present_catalog(self.catalog_version, true, true)
            && self.complete
            && self.references.iter().all(|r| r.available == Some(true));
        self.components.iter().filter_map(move |c| match c {
            Component::Button { action, .. } if ready => Some(action),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_version_matrix() {
        for (v1, v2, expected) in [
            (false, false, [false, false, false]),
            (false, true, [false, false, false]),
            (true, false, [true, false, false]),
            (true, true, [true, true, false]),
        ] {
            assert_eq!(
                [1, 2, 92].map(|version| can_present_catalog(version, v1, v2)),
                expected,
                "v1={v1}, v2={v2}"
            );
        }
    }
    #[test]
    fn catalog_version_only_enables_complete_supported_actions() {
        let mut surface: Surface = serde_json::from_value(json!({
            "catalog_version": 2, "surface_kind": "form", "layout": [{"id":"save"}],
            "components": [{"type":"button", "id":"save", "label":"Save", "action":{"type":"save_inputs", "fields":[]}}],
            "inputs": {}, "references": [], "complete": false
        })).unwrap();
        assert_eq!(surface.enabled_actions().count(), 0);
        surface.complete = true;
        for (version, expected) in [(1, 1), (2, 1), (92, 0)] {
            surface.catalog_version = version;
            assert_eq!(surface.enabled_actions().count(), expected);
        }
    }

    #[test]
    fn closed_components_and_actions() {
        for bad in [
            json!({"type":"script","id":"x"}),
            json!({"type":"text","text":"x","id":"t","href":"javascript:x"}),
            json!({"type":"button","id":"go","label":"go","action":{"type":"rpc","fields":[]}}),
            json!({"type":"button","id":"go","label":"go","action":{"type":"send_to_chat","fields":["x"],"recipient":"elsewhere"}}),
        ] {
            assert!(serde_json::from_value::<Component>(bad).is_err());
        }
    }
}
