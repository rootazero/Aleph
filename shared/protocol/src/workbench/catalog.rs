//! Closed, declarative surface format. No component carries executable code or source rows.
use super::{ResourceKey, ResourceKind, Revision};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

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

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub fn valid_layout(components: &[Component], layout: &[Placement]) -> bool {
    if components.len() > MAX_COMPONENTS || layout.len() != components.len() {
        return false;
    }
    let mut ids = HashSet::new();
    for component in components {
        let id = component.id();
        if !valid_id(id) || !ids.insert(id) {
            return false;
        }
    }
    let mut parents = HashMap::new();
    for node in layout {
        if !ids.contains(node.id.as_str())
            || parents.insert(&node.id, node.parent.as_ref()).is_some()
        {
            return false;
        }
    }
    // A bounded walk rejects both cycles and overly deep trees without recursion.
    for node in layout {
        let mut current = Some(&node.id);
        for _ in 0..MAX_DEPTH {
            let Some(id) = current else { break };
            let Some(parent) = parents.get(id) else {
                return false;
            };
            current = *parent;
        }
        if current.is_some() {
            return false;
        }
    }
    true
}

pub fn can_present_catalog(version: u32, v1: bool, v2: bool) -> bool {
    v1 && (version == CATALOG_VERSION || (version == COMPOSITION_VERSION && v2))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Surface {
    #[schemars(range(min = 1, max = 2))]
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
    Embed {
        id: String,
        reference: String,
        role: EmbedRole,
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
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EmbedRole {
    PriceChart,
    RiskTable,
    Grid,
    Trend,
    Paragraph,
    Diagnostic,
    Diff,
    Verification,
    Design,
}

impl Component {
    pub fn id(&self) -> &str {
        match self {
            Self::Text { id, .. }
            | Self::Table { id, .. }
            | Self::Chart { id, .. }
            | Self::Embed { id, .. }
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
    Document,
    DesignDraft,
    Evidence,
}
impl SourceKey {
    pub fn resource(&self) -> Option<ResourceKey> {
        Some(ResourceKey {
            session: self.session.clone(),
            id: self.id.clone(),
            kind: match self.kind {
                SourceKind::Sheet => ResourceKind::Sheet,
                SourceKind::Simulation => ResourceKind::Simulation,
                SourceKind::Document => ResourceKind::Document,
                SourceKind::DesignDraft => ResourceKind::DesignDraft,
                SourceKind::Evidence => return None,
            },
        })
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
    fn surface_schema_includes_negotiated_composition() {
        let schema = serde_json::to_value(schemars::schema_for!(Surface)).unwrap();
        assert_eq!(
            schema["properties"]["catalog_version"]["maximum"].as_f64(),
            Some(2.0)
        );
        assert_eq!(
            schema["$defs"]["EmbedRole"]["enum"]
                .as_array()
                .unwrap()
                .len(),
            9
        );
        assert_eq!(
            schema["$defs"]["SourceKind"]["enum"],
            json!([
                "sheet",
                "simulation",
                "document",
                "design_draft",
                "evidence"
            ])
        );
    }

    #[test]
    fn embed_wire_contract() {
        for role in [
            "price_chart",
            "risk_table",
            "grid",
            "trend",
            "paragraph",
            "diagnostic",
            "diff",
            "verification",
            "design",
        ] {
            let wire = json!({"type":"embed","id":"x","reference":"r","role":role});
            let component: Component = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(component.id(), "x");
            assert_eq!(serde_json::to_value(component).unwrap(), wire);
        }
        for bad in [
            json!({"type":"embed","id":"x","reference":"r"}),
            json!({"type":"embed","id":"x","reference":"r","role":"script"}),
        ] {
            assert!(serde_json::from_value::<Component>(bad).is_err());
        }
        for (kind, expected) in [
            ("document", Some(ResourceKind::Document)),
            ("design_draft", Some(ResourceKind::DesignDraft)),
            ("evidence", None),
        ] {
            let key: SourceKey =
                serde_json::from_value(json!({"session":"s","kind":kind,"id":"x"})).unwrap();
            assert_eq!(key.resource().map(|resource| resource.kind), expected);
        }
    }

    #[test]
    fn tool_schema_offers_composition_without_read_only_fields() {
        let schema = serde_json::to_string(&schemars::schema_for!(Surface)).unwrap();
        assert!(!schema.contains("\"available\""));
        for kind in ["embed", "document", "design_draft", "evidence"] {
            assert!(schema.contains(&format!("\"{kind}\"")));
        }
    }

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
