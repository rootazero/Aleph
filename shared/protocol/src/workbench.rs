//! Built-in conversation workspace declarations shared by Core and legacy clients.

// Derived struct decoders also accept positional sequences. Enter via MapAccess
// so the derived field checks still see every key, including duplicates.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a workbench object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Self::Value, A::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }
        d.deserialize_map(ObjectVisitor(std::marker::PhantomData))
    }
}

// Keep the wire fields, schema and public struct on a single declaration.
macro_rules! workbench_object {
    (
        $(#[derive($schema:ident)])?
        pub struct $name:ident {
            $($(#[$attr:meta])* pub $field:ident: $ty:ty,)*
        }
    ) => {
        #[derive(Clone, Debug, Eq, PartialEq, Serialize $(, $schema)?)]
        #[serde(deny_unknown_fields)]
        pub struct $name { $($(#[$attr])* pub $field: $ty,)* }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                #[derive(Deserialize $(, $schema)?)]
                #[serde(deny_unknown_fields)]
                struct Fields { $($(#[$attr])* $field: $ty,)* }
                let Object(fields) = Object::<Fields>::deserialize(d)?;
                Ok(Self { $($field: fields.$field,)* })
            }
        }
    };
}

pub mod answer;
pub mod application;
pub mod catalog;
pub mod design_review;
pub mod selection;
pub mod trade;

use crate::panel::{
    PanelTabDescriptor, PanelTabKey, PanelTabStatus, PanelUiCapabilityDeclaration,
    PanelUiCapabilityOrigin, PanelUiTrust, PANEL_BUILTIN_NAMESPACE, PANEL_UI_API_MAJOR,
};
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OfficeFormat {
    Markdown,
    Csv,
    Html,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ExportReceipt {
    pub key: ResourceKey,
    pub revision: Revision,
    pub request_id: String,
    pub format: OfficeFormat,
    pub artifact_id: String,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResourceKind {
    File,
    Canvas,
    Research,
    Webpage,
    Prototype,
    Tray,
    Activity,
    Approval,
    Sheet,
    DesignDraft,
    Surface,
    Document,
    #[schemars(skip)]
    Simulation,
    #[schemars(skip)]
    Application,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceKey {
    pub session: String,
    pub kind: ResourceKind,
    pub id: String,
}

/// Revisions travel as canonical decimal strings, including across JS clients.
#[derive(Clone, Copy, Debug, Eq, PartialEq, schemars::JsonSchema)]
#[schemars(with = "String")]
pub struct Revision(pub u64);

impl Serialize for Revision {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Revision {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let value = text.parse::<u64>().map_err(serde::de::Error::custom)?;
        if value.to_string() != text {
            return Err(serde::de::Error::custom(
                "expected canonical decimal revision",
            ));
        }
        Ok(Self(value))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub key: ResourceKey,
    pub revision: Revision,
    pub body: Body,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Body {
    Surface(catalog::Surface),
    #[schemars(skip)]
    #[serde(skip_deserializing)]
    UnsupportedSurface {
        catalog_version: u32,
        original_document: String,
    },
    Sheet(Grid),
    #[serde(with = "blocks_wire")]
    #[schemars(with = "blocks_wire::Blocks")]
    Document(Vec<Block>),
    #[schemars(skip)]
    Simulation(trade::Simulation),
}

// Internally tagged bodies use an object for both sheets and documents.
mod blocks_wire {
    use super::*;
    #[derive(Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Blocks {
        blocks: Vec<Block>,
    }
    pub(super) fn serialize<S: serde::Serializer>(
        blocks: &[Block],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Borrowed<'a> {
            blocks: &'a [Block],
        }
        Borrowed { blocks }.serialize(serializer)
    }
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<Block>, D::Error> {
        Ok(Blocks::deserialize(deserializer)?.blocks)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Block {
    Title { id: String, text: String },
    Paragraph { id: String, text: String },
    List { id: String, items: Vec<String> },
    Grid { id: String, grid: Grid },
}
impl Block {
    pub fn id(&self) -> &str {
        match self {
            Self::Title { id, .. }
            | Self::Paragraph { id, .. }
            | Self::List { id, .. }
            | Self::Grid { id, .. } => id,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Grid {
    pub rows: Vec<String>,
    pub columns: Vec<String>,
    /// Legacy text and Core-rendered values for preview and existing readers.
    pub cells: CellMap<String>,
    #[serde(default, skip_serializing_if = "CellMap::is_empty")]
    pub sources: CellMap<CellValue>,
    #[serde(default, skip_serializing_if = "CellMap::is_empty")]
    pub styles: CellMap<CellStyle>,
}

pub type CellMap<T> = std::collections::BTreeMap<String, std::collections::BTreeMap<String, T>>;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum CellValue {
    Text(String),
    Number { number: String },
    Formula { formula: String },
}

#[derive(
    Clone, Copy, Default, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct CellStyle {
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub italic: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub key: ResourceKey,
    pub request_id: String,
    pub base_revision: Revision,
    pub ops: Vec<Op>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    AppendComponents {
        components: Vec<catalog::Component>,
        layout: Vec<catalog::Placement>,
        #[serde(default)]
        references: Vec<catalog::Reference>,
    },
    FinishSurface {},
    RefreshReference {
        id: String,
        revision: Revision,
    },
    SetInput {
        id: String,
        value: String,
    },
    MoveComponent {
        id: String,
        parent: Option<String>,
        index: usize,
    },
    PutBlock {
        block: Block,
    },
    RemoveBlock {
        block_id: String,
    },
    CopyGrid {
        source: ResourceKey,
        revision: Revision,
        block_id: String,
    },
    EditGrid {
        block_id: String,
        edits: Vec<Op>,
    },
    Paste {
        row_id: String,
        column_id: String,
        values: Vec<Vec<CellValue>>,
    },
    SetStyle {
        row_id: String,
        column_id: String,
        style: CellStyle,
    },
    InsertRow {
        index: usize,
        id: String,
    },
    InsertColumn {
        index: usize,
        id: String,
    },
    DeleteRow {
        id: String,
    },
    DeleteColumn {
        id: String,
    },
    SetCell {
        row_id: String,
        column_id: String,
        text: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub key: ResourceKey,
    pub request_id: String,
    pub revision: Revision,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "slot", rename_all = "snake_case")]
pub enum PanelPlacement {
    MainTab,
    Workspace(WorkspaceSpec),
}

impl PanelPlacement {
    pub fn is_main(&self) -> bool {
        matches!(self, Self::MainTab)
    }
}

impl<'de> Deserialize<'de> for PanelPlacement {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Only an empty set of extra descriptor fields can represent a legacy tab.
        #[derive(Deserialize)]
        #[serde(tag = "slot", rename_all = "snake_case", deny_unknown_fields)]
        enum Tagged {
            MainTab {},
            Workspace(WorkspaceSpec),
        }
        #[derive(Deserialize)]
        #[serde(untagged, deny_unknown_fields)]
        enum Wire {
            Explicit(Tagged),
            Legacy {},
        }
        Ok(match Wire::deserialize(deserializer)? {
            Wire::Legacy {} | Wire::Explicit(Tagged::MainTab {}) => Self::MainTab,
            Wire::Explicit(Tagged::Workspace(spec)) => Self::Workspace(spec),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewId {
    Files,
    Canvas,
    Research,
    Browser,
    Design,
    Tray,
    Activity,
    Approvals,
    Sheet,
    DesignDraft,
    Document,
    Trade,
    Catalog,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Renderer {
    Native,
    WebviewHtml,
    WebviewOrigin,
    PixelStream,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Session,
    DesktopIpc,
    TrayFeature,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceContext {
    Session,
    Project,
    Subject,
    Run,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceSpec {
    pub view_id: ViewId,
    pub renderer: Renderer,
    pub document_kind: String,
    pub accepts: Vec<String>,
    pub capability: String,
    pub availability: Availability,
    pub context: Vec<WorkspaceContext>,
}

pub const WORKSPACE_VERSION: &str = "1.0.0";
const BASE: &str = "./workspace/";

impl ViewId {
    const LEGACY: [Self; 8] = [
        Self::Files,
        Self::Canvas,
        Self::Research,
        Self::Browser,
        Self::Design,
        Self::Tray,
        Self::Activity,
        Self::Approvals,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Canvas => "canvas",
            Self::Research => "research",
            Self::Browser => "browser",
            Self::Design => "design",
            Self::Tray => "tray",
            Self::Activity => "activity",
            Self::Approvals => "approvals",
            Self::Sheet => "sheet",
            Self::Document => "document",
            Self::Trade => "trade",
            Self::Catalog => "catalog",
            Self::DesignDraft => "design_draft",
        }
    }

    fn spec(self) -> WorkspaceSpec {
        use WorkspaceContext::{Project, Run, Session, Subject};
        let (document_kind, renderer, availability, context) = match self {
            Self::Files => (
                "file",
                Renderer::Native,
                Availability::Session,
                vec![Session, Project],
            ),
            Self::Canvas => (
                "canvas",
                Renderer::Native,
                Availability::Session,
                vec![Session],
            ),
            Self::Research => (
                "research",
                Renderer::Native,
                Availability::Session,
                vec![Session, Run],
            ),
            Self::Browser => (
                "webpage",
                Renderer::PixelStream,
                Availability::DesktopIpc,
                vec![Session],
            ),
            Self::Design => (
                "prototype",
                Renderer::PixelStream,
                Availability::DesktopIpc,
                vec![Session, Project],
            ),
            Self::Tray => (
                "tray",
                Renderer::Native,
                Availability::TrayFeature,
                vec![Subject],
            ),
            Self::Activity => (
                "activity",
                Renderer::Native,
                Availability::Session,
                vec![Session, Run],
            ),
            Self::DesignDraft => (
                "design_draft",
                Renderer::Native,
                Availability::Session,
                vec![Session, Project],
            ),
            Self::Catalog => (
                "surface",
                Renderer::Native,
                Availability::Session,
                vec![Session, Project, Subject],
            ),
            Self::Trade => (
                "simulation",
                Renderer::Native,
                Availability::Session,
                vec![Session, Project],
            ),
            Self::Document => (
                "document",
                Renderer::Native,
                Availability::Session,
                vec![Session, Project],
            ),
            Self::Sheet => (
                "sheet",
                Renderer::Native,
                Availability::Session,
                vec![Session, Project],
            ),
            Self::Approvals => (
                "approval",
                Renderer::Native,
                Availability::Session,
                vec![Session, Subject],
            ),
        };
        WorkspaceSpec {
            view_id: self,
            renderer,
            document_kind: document_kind.into(),
            accepts: vec![document_kind.into()],
            capability: self.as_str().into(),
            availability,
            context,
        }
    }
}

pub fn is_workspace_key(key: &PanelTabKey) -> bool {
    key.plugin_id == PANEL_BUILTIN_NAMESPACE
        && ViewId::LEGACY
            .iter()
            .chain([
                &ViewId::Sheet,
                &ViewId::DesignDraft,
                &ViewId::Document,
                &ViewId::Trade,
                &ViewId::Catalog,
            ])
            .any(|view| view.as_str() == key.tab_id)
}

pub fn valid_placement(row: &PanelTabDescriptor) -> bool {
    match &row.placement {
        PanelPlacement::MainTab => !is_workspace_key(&row.key) && !row.entry.starts_with(BASE),
        PanelPlacement::Workspace(spec) => {
            row.key.plugin_id == PANEL_BUILTIN_NAMESPACE
                && row.trust == PanelUiTrust::Verified
                && row.key.tab_id == spec.view_id.as_str()
                && row.entry.strip_prefix(BASE) == Some(spec.view_id.as_str())
                && *spec == spec.view_id.spec()
        }
    }
}

pub fn legacy_workspace_declarations() -> Vec<PanelUiCapabilityDeclaration> {
    declarations(ViewId::LEGACY.into_iter())
}

pub fn workspace_declarations() -> Vec<PanelUiCapabilityDeclaration> {
    declarations(ViewId::LEGACY.into_iter().chain([ViewId::Sheet]))
}

pub fn negotiated_workspace_declarations(
    sheet: bool,
    design: bool,
    document: bool,
    trade: bool,
    catalog: bool,
) -> Vec<PanelUiCapabilityDeclaration> {
    declarations(
        ViewId::LEGACY
            .into_iter()
            .chain(sheet.then_some(ViewId::Sheet))
            .chain(design.then_some(ViewId::DesignDraft))
            .chain(document.then_some(ViewId::Document))
            .chain(trade.then_some(ViewId::Trade))
            .chain(catalog.then_some(ViewId::Catalog)),
    )
}

fn declarations(views: impl Iterator<Item = ViewId>) -> Vec<PanelUiCapabilityDeclaration> {
    views
        .enumerate()
        .map(|(order, view)| {
            let id = view.as_str();
            PanelUiCapabilityDeclaration {
                descriptor: PanelTabDescriptor {
                    placement: PanelPlacement::Workspace(view.spec()),
                    key: PanelTabKey {
                        plugin_id: PANEL_BUILTIN_NAMESPACE.into(),
                        tab_id: id.into(),
                    },
                    label: id.into(),
                    icon: id.into(),
                    order: order as i32,
                    entry: format!("{BASE}{id}"),
                    api_major: PANEL_UI_API_MAJOR,
                    trust: PanelUiTrust::Verified,
                    permissions: Vec::new(),
                    status: PanelTabStatus::Enabled,
                    status_detail: None,
                },
                origin: PanelUiCapabilityOrigin::BuiltIn,
                plugin_version: WORKSPACE_VERSION.into(),
                asset_integrity: None,
                public_base: BASE.into(),
                source_revision: 0,
            }
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Presentation {
    Editor,
    Preview,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresentedDocument {
    pub session_instance: String,
    pub document: Document,
    pub can_edit: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_html: Option<String>,
    /// UTF-8 chunks for previews that exceed the per-string limit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preview_html_parts: Vec<String>,
    /// Only for a simulation editor. The visible bars alone cannot indicate exhaustion.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_for_data: Option<bool>,
}
