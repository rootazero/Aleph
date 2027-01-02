//! NSH UI set `aleph/panel` for the shared TSX Panel shell.
//!
//! A thin binding over the runtime-neutral Panel model in `shared-ui-logic`
//! (registry, snapshot projection, layout restore and edits). The TSX shell
//! calls these functions and never re-implements those rules, so Desktop (the
//! embedded AppView) and Web (the wasm package) read one implementation.
//!
//! Values cross into TSX as JSON (`unknown` in TS) so the surface stays a few
//! functions rather than a mirrored type per Rust struct.

use aleph_protocol::panel::{
    PanelTabDescriptor, PanelTabKey, PanelTabStatus, PanelUiCapabilityDeclaration,
    PanelUiCapabilityOrigin, PanelUiCapabilitySnapshot, PanelUiTrust, PANEL_UI_API_MAJOR,
};
use nsh_core::prelude::*;
use nsh_core::JsonValue;
use serde_json::json;
use shared_ui_logic::panel::layout::{
    is_retired_tab, layout_storage_key, restore, LayoutRepair, LayoutSlot, PanelLayout,
};
use shared_ui_logic::panel::projection::PanelProjection;
use shared_ui_logic::panel::registry::BUILTIN_NAMESPACE;
use shared_ui_logic::prefs::appearance::{
    theme_tokens, AltitudeColors, Appearance, Backdrop, DarkAltitude, Density, FontScale,
    LightAltitude, Roundness,
};
use shared_ui_logic::prefs::commands::{resolve_bindings, CommandKey, KeyProblem, KeySource};
use shared_ui_logic::prefs::{self, Binding, PanelPrefs, PrefsRepair};
use shared_ui_logic::transcript::chat_panel::ChatState;

mod canvas;
mod design_review;
mod module_source;
mod pairing_qr;
mod terminal;
mod viewer;
mod workbench;
use canvas::CanvasModel;
use terminal::TerminalModel;
use viewer::ViewerModel;

#[native_module("aleph/panel")]
fn native(registry: &mut Registry) {
    registry.module::<PanelModel>();
    registry.module::<NebulaModel>();
    registry.class::<ChatModel>();
    registry.class::<MarkdownChunks>();
    registry.class::<BrowserCaptureVad>();
    registry.class::<CanvasModel>();
    registry.class::<design_review::DesignReviewModel>();
    registry.class::<TerminalModel>();
    registry.class::<ViewerModel>();
    registry.class::<AlertModel>();
    registry.class::<workbench::WorkbenchModel>();
}

/// System alerts for the Panel's current Gateway connection.
#[class]
pub struct AlertModel {
    state: shared_ui_logic::alerts::AlertProjection,
}

#[class]
impl AlertModel {
    /// Constructs an empty connection-local projection.
    pub fn new() -> Self {
        Self {
            state: Default::default(),
        }
    }

    /// Records an admitted Gateway notification and reports a change.
    pub fn receive(&mut self, topic: String, data: JsonValue) -> bool {
        self.state.receive(&topic, &data)
    }

    /// Dismisses one alert by key for the active connection.
    pub fn dismiss(&mut self, key: String) {
        self.state.dismiss(&key);
    }

    /// Dismisses every currently known alert.
    pub fn dismiss_all(&mut self) {
        self.state.dismiss_all();
    }

    /// Returns active undismissed alerts in display order.
    pub fn visible(&self) -> JsonValue {
        json!(self.state.visible())
    }
}

/// The bytes of a single Markdown export, including split UTF-8 sequences.
#[class]
pub struct MarkdownChunks {
    size: usize,
    bytes: Vec<u8>,
}

#[class]
impl MarkdownChunks {
    /// Start a copy with the byte count from its export receipt.
    pub fn new(size: u32) -> Self {
        Self {
            size: size as usize,
            bytes: Vec::new(),
        }
    }

    /// Accept one complete Gateway chunk and return the next byte offset.
    pub fn append(&mut self, data: String) -> Option<u32> {
        use aleph_protocol::artifact::{DOWNLOAD_CHUNK_BYTES, MAX_ARTIFACT_BYTES};
        use base64::Engine;

        if self.size > MAX_ARTIFACT_BYTES as usize || self.bytes.len() >= self.size {
            return None;
        }
        let expected = (self.size - self.bytes.len()).min(DOWNLOAD_CHUNK_BYTES as usize);
        if data.len() != expected.div_ceil(3) * 4 {
            return None;
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .ok()?;
        if bytes.len() != expected {
            return None;
        }
        if self.bytes.is_empty() {
            self.bytes.reserve_exact(self.size);
        }
        self.bytes.extend_from_slice(&bytes);
        Some(self.bytes.len() as u32)
    }

    /// Return only a complete, valid UTF-8 document.
    pub fn finish(&mut self) -> Option<String> {
        if self.bytes.len() != self.size || self.size == 0 {
            return None;
        }
        String::from_utf8(std::mem::take(&mut self.bytes)).ok()
    }
}

/// The transcript state for one mounted Chat tab.
#[class]
pub struct ChatModel {
    state: ChatState,
}

#[class]
impl ChatModel {
    /// Constructs an independent transcript for the mounted tab.
    pub fn new() -> Self {
        Self {
            state: ChatState::default(),
        }
    }

    /// Selects a session and clears all provisional rows.
    pub fn reset(&mut self, session: String) {
        self.state.reset(session);
    }

    /// Reconciles session checklist events and returns a render patch or history request.
    pub fn accept_plan_event(&mut self, generation: u64, event: JsonValue) -> JsonValue {
        self.state.accept_plan_event(generation, event)
    }

    /// Starts a request for the selected conversation’s child tree.
    pub fn begin_child_snapshot(&mut self) -> u32 {
        self.state.begin_child_snapshot()
    }

    /// Reconciles an authorized child snapshot with live events.
    pub fn merge_child_snapshot(&mut self, request: u32, result: JsonValue) -> JsonValue {
        self.state.merge_child_snapshot(request, result)
    }

    /// Projects a child lifecycle event scoped to the selected conversation.
    pub fn accept_child_event(&mut self, event: JsonValue) -> JsonValue {
        self.state.accept_child_event(event)
    }

    /// Adds the optimistic user row and opens the early-event buffer.
    pub fn begin_send(&mut self, text: String, now_ms: u64) -> JsonValue {
        self.state.begin_send(text, now_ms)
    }

    /// Reconciles the optimistic row with the acknowledged run, if any.
    pub fn resolve_send(&mut self, session: String, run: Option<String>, now_ms: u64) -> JsonValue {
        self.state.resolve_send(session, run, now_ms)
    }

    /// Applies one typed event and returns only the affected rows.
    pub fn accept(&mut self, event: JsonValue) -> JsonValue {
        self.state.accept(event)
    }

    /// Drops unconfirmed answer controls when history could not be reconciled.
    pub fn discard_sealed_answers(&mut self) -> JsonValue {
        self.state.discard_sealed_answers()
    }

    /// Marks the live suffix incomplete when the host reports an interruption.
    pub fn interrupt(&mut self) -> JsonValue {
        self.state.interrupt()
    }

    /// Allows composing after an interrupted run without claiming it completed.
    pub fn resume_composing(&mut self) -> JsonValue {
        self.state.resume_composing()
    }

    /// Binds cached evidence to the catalog grant before merging a history page.
    pub fn bind_review_grant(&mut self, grant: String) {
        self.state.bind_review_grant(grant);
    }

    /// Binds cached selection notes to the shell grant before merging a history page.
    pub fn bind_feedback_grant(&mut self, grant: String) {
        self.state.bind_feedback_grant(grant);
    }

    /// Returns the visible snapshot after reconciling committed history.
    pub fn replace_history(&mut self, history: JsonValue, details: JsonValue) -> JsonValue {
        self.state.replace_history(history, details)
    }

    /// Joins an older window without changing the live run.
    pub fn prepend_history(&mut self, history: JsonValue, requested_before: String) -> JsonValue {
        self.state.prepend_history(history, requested_before)
    }

    /// Updates the details of already represented runs, independently of history reads.
    pub fn apply_history_details(&mut self, run_ids: Vec<String>, details: JsonValue) -> JsonValue {
        self.state.apply_history_details(run_ids, details)
    }

    /// Show the last measured request without imputing provider usage.
    pub fn context_occupancy(&self, measurement: JsonValue, terminal: bool) -> JsonValue {
        use shared_ui_logic::transcript::{project_occupancy, ContextOccupancy};

        let tokens = |key| {
            measurement[key]
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
        };
        let used = tokens("context_tokens").filter(|value| !terminal || *value > 0);
        let window = tokens("context_window");
        let occupancy = project_occupancy(used, window, None);
        match occupancy {
            ContextOccupancy::Measured {
                used_tokens,
                window_tokens,
                ..
            } => serde_json::json!({ "used": used_tokens, "window": window_tokens }),
            ContextOccupancy::CapacityOnly { window_tokens } => {
                serde_json::json!({ "window": window_tokens })
            }
            ContextOccupancy::Unknown => JsonValue::Null,
        }
    }

    /// Keep the effective token until the Panel renders it in its current locale.
    pub fn halt_token(&self, summary: JsonValue) -> Option<String> {
        use aleph_protocol::terminate::effective_token;

        effective_token(
            summary["terminate_reason"].as_str(),
            summary["terminate_detail"].as_str(),
        )
        .map(str::to_owned)
    }

    pub fn cache_percentage(&self, event: JsonValue) -> Option<u64> {
        shared_ui_logic::transcript::provider_cache_percentage(&event)
    }

    pub fn context_view(&self, breakdown: JsonValue) -> JsonValue {
        serde_json::from_value(breakdown).map_or(JsonValue::Null, |report| {
            shared_ui_logic::transcript::panel_context_view(&report)
        })
    }

    /// Layout only the bounded, inert flowchart subset.
    pub fn mermaid_view(&self, source: String) -> JsonValue {
        use shared_ui_logic::transcript::mermaid::{layout_flowchart, FlowchartFallback};
        match layout_flowchart(&source) {
            Ok(scene) => json!({"scene": scene}),
            Err(reason) => json!({"reason": match reason {
                FlowchartFallback::SourceLimit | FlowchartFallback::NodeLimit |
                FlowchartFallback::EdgeLimit | FlowchartFallback::LabelLimit |
                FlowchartFallback::CanvasLimit => "diagram exceeds limits",
                _ => "unsupported diagram",
            }}),
        }
    }

    /// Paintable rows for the layout selected by the host.
    pub fn diff_view(&self, key: String, expanded: bool, split: bool) -> JsonValue {
        project_diff(self.state.diff_body(&key).unwrap_or_default(), expanded, split)
    }

    /// Render an authorized workbench snapshot independently of the active transcript.
    pub fn evidence_diff(input: JsonValue, expanded: bool, split: bool) -> JsonValue {
        let Ok(changes) = serde_json::from_value::<Vec<aleph_protocol::FileChange>>(input) else {
            return json!([]);
        };
        let mut paths = std::collections::HashSet::new();
        if changes.iter().any(|change| {
            change.kind != aleph_protocol::FileChangeKind::Modified
                || change.path.trim().is_empty()
                || !paths.insert(&change.path)
                || change.unavailable.is_some()
                || change.hunk_line_count() == 0
                || change.versions.is_none()
        }) {
            return json!([]);
        }
        project_diff(&changes, expanded, split)
    }

    /// Decode the history protocol before presenting diagnostics or process status.
    pub fn evidence_check(input: JsonValue) -> JsonValue {
        json!(serde_json::from_value::<aleph_protocol::session_thread::HistoryCodeCheck>(input).ok())
    }
}

fn project_diff(input: &[aleph_protocol::FileChange], expanded: bool, split: bool) -> JsonValue {
    use shared_ui_logic::transcript::{diff_rows, split_diff_rows, stats_label, DiffView};
    let changes: Vec<_> = input
        .iter()
        .map(|change| {
            let label = stats_label(change);
            let (lines, pairs, hidden, hidden_hunks) = if split {
                match split_diff_rows(change, expanded) {
                    DiffView::Unavailable(_) => (json!([]), json!([]), 0, 0),
                    DiffView::Rows(body) => (
                        json!([]),
                        json!(body.rows),
                        body.hidden_rows,
                        body.hidden_hunks,
                    ),
                }
            } else {
                match diff_rows(change, expanded) {
                    DiffView::Unavailable(_) => (json!([]), json!([]), 0, 0),
                    DiffView::Rows(body) => (
                        json!(body.rows),
                        json!([]),
                        body.hidden_rows,
                        body.hidden_hunks,
                    ),
                }
            };
            let (label, unavailable) = match change.unavailable {
                Some(_) if label.starts_with('+') => (
                    label,
                    Some("Diff unavailable: too large to show".to_owned()),
                ),
                Some(_) => (String::new(), Some(label)),
                None => (label, None),
            };
            json!({"path": change.path, "label": label, "unavailable": unavailable,
            "lines": lines, "pairs": pairs, "hidden": hidden, "hiddenHunks": hidden_hunks})
        })
        .collect();
    json!(changes)
}
/// One instance per browser capture. The page owns PCM; only the sample
/// clock, RMS and final half-open range cross the NSH module boundary.
#[class]
pub struct BrowserCaptureVad(shared_ui_logic::voice::CaptureVad);

#[class]
impl BrowserCaptureVad {
    /// Starts a sample clock at zero for one capture.
    pub fn new() -> Self {
        Self(shared_ui_logic::voice::CaptureVad::default())
    }

    /// Returns the normalized sample rate, frame size, and clip bound.
    pub fn config() -> JsonValue {
        use aleph_protocol::panel_voice::{MAX_UTTERANCE_SAMPLES, SAMPLE_RATE_HZ};
        use shared_ui_logic::voice::CAPTURE_FRAME_SAMPLES;

        json!({
            "sample_rate_hz": SAMPLE_RATE_HZ,
            "frame_samples": CAPTURE_FRAME_SAMPLES,
            "max_utterance_samples": MAX_UTTERANCE_SAMPLES,
        })
    }

    /// Feeds a normalized RMS frame at its exclusive sample offset.
    pub fn observe(&mut self, end_sample: u32, rms: f64) -> JsonValue {
        let rms = if (0.0..=1.0).contains(&rms) {
            rms as f32
        } else {
            f32::NAN
        };
        browser_vad_decision(self.0.observe(end_sample as usize, rms))
    }

    /// Discards incomplete speech or seals the observed range on manual finish.
    pub fn finish(&mut self) -> JsonValue {
        browser_vad_decision(self.0.finish())
    }
}

fn browser_vad_decision(decision: shared_ui_logic::voice::CaptureDecision) -> JsonValue {
    use shared_ui_logic::voice::CaptureDecision;
    match decision {
        CaptureDecision::Continue => json!({ "kind": "continue" }),
        CaptureDecision::NoSpeech => json!({ "kind": "no_speech" }),
        CaptureDecision::InvalidInput => json!({ "kind": "invalid_input" }),
        CaptureDecision::Seal {
            first_sample,
            end_sample,
            limit_reached,
        } => json!({
            "kind": "seal",
            "first_sample": first_sample,
            "end_sample": end_sample,
            "limit_reached": limit_reached,
        }),
    }
}

/// One built-in module the TSX shell renders itself.
struct ShellModule {
    tab_id: &'static str,
    label: &'static str,
    icon: &'static str,
    order: i32,
}

/// Tabs implemented by the TSX shell. Community tabs come from validated
/// capability declarations and render in the browser Panel.
const SHELL_MODULES: [ShellModule; 2] = [
    ShellModule {
        tab_id: "overview",
        label: "Dashboard",
        icon: "layout-dashboard",
        order: -30,
    },
    ShellModule {
        tab_id: "chat",
        label: "Chat",
        icon: "message-circle",
        order: -15,
    },
];

const SHELL_PUBLIC_BASE: &str = "shell/";

fn is_shell_module(key: &PanelTabKey) -> bool {
    key.plugin_id == BUILTIN_NAMESPACE
        && (key.tab_id == aleph_protocol::memory_graph::NEBULA_TAB_ID
            || matches!(
                key.tab_id.as_str(),
                "teams" | "agents" | "projects" | "terminal"
            )
            || SHELL_MODULES
                .iter()
                .any(|module| module.tab_id == key.tab_id))
}

/// Add the shell's own modules to a Core snapshot as built-in declarations,
/// so they pass the same projection validation as Core's. A key Core already
/// declares keeps Core's descriptor; this renderer still draws it in TSX.
fn with_shell_modules(snapshot: PanelUiCapabilitySnapshot) -> PanelUiCapabilitySnapshot {
    let revision = snapshot.revision;
    let mut declarations = snapshot.declarations;
    // Workspace declarations must reach projection validation even with a retired key.
    declarations.retain(|declaration| {
        !declaration.descriptor.placement.is_main() || !is_retired_tab(&declaration.descriptor.key)
    });
    for module in &SHELL_MODULES {
        let key = PanelTabKey {
            plugin_id: BUILTIN_NAMESPACE.into(),
            tab_id: module.tab_id.into(),
        };
        if declarations
            .iter()
            .any(|declaration| declaration.descriptor.key == key)
        {
            continue;
        }
        declarations.push(PanelUiCapabilityDeclaration {
            descriptor: PanelTabDescriptor {
                placement: aleph_protocol::workbench::PanelPlacement::MainTab,
                key,
                label: module.label.into(),
                icon: module.icon.into(),
                order: module.order,
                entry: format!("{SHELL_PUBLIC_BASE}{}", module.tab_id),
                api_major: PANEL_UI_API_MAJOR,
                trust: PanelUiTrust::Verified,
                permissions: Vec::new(),
                status: PanelTabStatus::Enabled,
                status_detail: None,
            },
            origin: PanelUiCapabilityOrigin::BuiltIn,
            plugin_version: env!("CARGO_PKG_VERSION").into(),
            asset_integrity: None,
            public_base: SHELL_PUBLIC_BASE.into(),
            source_revision: revision,
        });
    }
    PanelUiCapabilitySnapshot::new(revision, declarations)
}

/// Project a `panel.capabilities.snapshot` result. A missing, malformed or
/// rejected snapshot leaves only the shell's modules and reports why; it
/// never mounts part of a rejected snapshot.
fn project(snapshot: JsonValue, connection: &JsonValue) -> (PanelProjection, Option<&'static str>) {
    let empty = || PanelUiCapabilitySnapshot::new(0, Vec::new());
    let missing = snapshot.is_null();
    let parsed = if missing {
        Ok(empty())
    } else {
        let minimum = connection["generation"].as_u64().unwrap_or_default();
        let context = snapshot
            .get("project_context")
            .map(|value| {
                serde_json::from_value::<aleph_protocol::panel::PanelProjectSelection>(
                    value.clone(),
                )
            })
            .transpose();
        match context {
            Err(_) => Err("invalid_snapshot"),
            Ok(context)
                if context.as_ref().map_or(0, |selection| selection.generation) < minimum =>
            {
                Err("stale_project")
            }
            Ok(None) if connection["workspace_v1"] == true => Err("invalid_snapshot"),
            _ => serde_json::from_value::<PanelUiCapabilitySnapshot>(snapshot)
                .map_err(|_| "invalid_snapshot"),
        }
    };
    let projected = parsed.and_then(|mut snapshot| {
        if !missing && snapshot.revision < connection["revision"].as_u64().unwrap_or_default() {
            return Err("stale_snapshot");
        }
        if connection["workspace_v1"] == false && connection["connected"] == true && !missing {
            if snapshot
                .declarations
                .iter()
                .any(|row| !row.descriptor.placement.is_main())
            {
                return Err("unexpected_workspace");
            }
            snapshot.declarations.extend(
                aleph_protocol::workbench::legacy_workspace_declarations()
                    .into_iter()
                    .map(|mut row| {
                        row.source_revision = snapshot.revision;
                        row
                    }),
            );
        }
        PanelProjection::from_snapshot(with_shell_modules(snapshot))
            .map_err(|error| error.reason_code())
    });
    match projected {
        Ok(projection) => (projection, None),
        Err(reason) => (
            PanelProjection::from_snapshot(with_shell_modules(empty()))
                .expect("the shell's own modules are valid built-ins"),
            Some(reason),
        ),
    }
}

fn status_name(status: &PanelTabStatus) -> &'static str {
    match status {
        PanelTabStatus::Enabled => "enabled",
        PanelTabStatus::Disabled => "disabled",
        PanelTabStatus::Incompatible => "incompatible",
        PanelTabStatus::Failed => "failed",
    }
}

fn renderer(key: &PanelTabKey) -> &'static str {
    if is_shell_module(key) {
        "tsx"
    } else {
        "dom"
    }
}

fn layout_json(layout: &PanelLayout) -> JsonValue {
    let qualified =
        |keys: &[PanelTabKey]| -> Vec<String> { keys.iter().map(PanelTabKey::qualified).collect() };
    json!({
        "order": qualified(&layout.order),
        "hidden": qualified(&layout.hidden),
        "active": layout.active.as_ref().map(PanelTabKey::qualified),
    })
}

/// Parse a qualified `plugin:tab` key; identity segments never contain `:`.
fn parse_key(qualified: &str) -> Option<PanelTabKey> {
    let (plugin_id, tab_id) = qualified.split_once(':')?;
    Some(PanelTabKey {
        plugin_id: plugin_id.into(),
        tab_id: tab_id.into(),
    })
}

/// Apply one edit to a stored layout the shell got from `view`. Returns the
/// new stored form, or `None` when the stored form or the key is not valid.
fn edit(
    stored: &str,
    key: &str,
    apply: impl FnOnce(&mut PanelLayout, &PanelTabKey) -> bool,
) -> Option<String> {
    let mut layout: PanelLayout = serde_json::from_str(stored).ok()?;
    let key = parse_key(key)?;
    apply(&mut layout, &key).then(|| layout.to_json())
}

/// Stored preferences as `restore` reads them, ignoring any repair: the shell
/// only edits the `stored` form it got back from `prefs`.
fn stored_prefs(stored: &str) -> PanelPrefs {
    prefs::restore(Some(stored)).prefs
}

/// The canonical keystroke text, or `None` when `text` is not a keystroke.
fn normalize(text: &str, apple: bool) -> Option<String> {
    nsh_core::keymap::Keystroke::parse_with(text, apple)
        .ok()
        .map(|keystroke| keystroke.to_string())
}

/// A string field of a JSON object, or `""`.
fn text_field<'a>(value: &'a JsonValue, name: &str) -> &'a str {
    value
        .get(name)
        .and_then(JsonValue::as_str)
        .unwrap_or_default()
}

type FileSaveFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, String>>>>;
use aleph_protocol::artifact::ArtifactSource;

type ArtifactSaver = fn(String, String, ArtifactSource) -> FileSaveFuture;
type PanelExportSaver = fn(PanelExport, Vec<u8>) -> FileSaveFuture;
static BACKDROP_BLOCKED: std::sync::OnceLock<()> = std::sync::OnceLock::new();

/// Veto unsafe backdrop readback before mounting the native Panel.
pub fn block_backdrop_sampling() {
    let _ = BACKDROP_BLOCKED.set(());
}

static ARTIFACT_SAVER: std::sync::OnceLock<ArtifactSaver> = std::sync::OnceLock::new();
static PANEL_EXPORT_SAVER: std::sync::OnceLock<PanelExportSaver> = std::sync::OnceLock::new();
const MAX_PANEL_EXPORT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy)]
pub enum PanelExport {
    Memory,
    MemoryMarkdown,
    CanvasPng,
    CanvasSvg,
}

impl PanelExport {
    pub fn filename(self) -> &'static str {
        match self {
            Self::Memory => "aleph-memory.json",
            Self::MemoryMarkdown => "aleph-memory.md",
            Self::CanvasPng => "aleph-canvas.png",
            Self::CanvasSvg => "aleph-canvas.svg",
        }
    }
}

async fn save_panel_export(kind: PanelExport, bytes: Vec<u8>) -> Result<bool, String> {
    if bytes.len() > MAX_PANEL_EXPORT_BYTES {
        return Err("Panel export is too large".into());
    }
    let saver = PANEL_EXPORT_SAVER
        .get()
        .ok_or("Native file saving is unavailable")?;
    saver(kind, bytes).await
}

async fn save_artifact(
    session_key: String,
    id: String,
    source: ArtifactSource,
) -> Result<bool, String> {
    let saver = ARTIFACT_SAVER
        .get()
        .ok_or("Native file saving is unavailable")?;
    saver(session_key, id, source).await
}

/// Install the desktop host operation for a user-selected artifact destination.
pub fn install_artifact_saver(saver: ArtifactSaver) {
    let _ = ARTIFACT_SAVER.set(saver);
}

pub fn install_panel_export_saver(saver: PanelExportSaver) {
    let _ = PANEL_EXPORT_SAVER.set(saver);
}

/// The Panel model the TSX shell reads: projection, layout and its edits.
#[module]
pub struct PanelModel;

#[module]
impl PanelModel {
    /// Present the selected provider's refresh result using the shared verdict.
    pub fn provider_model_refresh(result: JsonValue, provider: String) -> Option<JsonValue> {
        use aleph_protocol::providers::{ModelsRefreshResult, RefreshOutcome};
        let result = serde_json::from_value::<ModelsRefreshResult>(result).ok()?;
        let row = result
            .providers
            .into_iter()
            .find(|row| row.provider == provider)?;
        let outcome = match row.outcome() {
            RefreshOutcome::Live => "live",
            RefreshOutcome::Stale => "stale",
            RefreshOutcome::NotApplicable => "unavailable",
            RefreshOutcome::Failed => "failed",
        };
        let models: Vec<_> = row.models.into_iter().map(|model| model.id).collect();
        Some(serde_json::json!({ "outcome": outcome, "models": models, "error": row.error }))
    }

    /// Encode the exact Gateway pairing URL as a local PNG data URL.
    pub fn pairing_qr_data_url(url: String) -> Option<String> {
        pairing_qr::data_url(&url)
    }

    /// Decode the canonical paired-device roster before rendering any row.
    pub fn paired_devices(result: JsonValue) -> Option<JsonValue> {
        let roster =
            serde_json::from_value::<aleph_protocol::devices::PairedDeviceList>(result).ok()?;
        Some(serde_json::Value::Array(
            roster
                .devices
                .iter()
                .map(|device| {
                    serde_json::json!({
                        "device_id": device.device_id,
                        "device_name": device.device_name,
                        "connected": device.connected,
                        "last_seen_at": device.last_seen_at,
                        "connected_since": device.connected_since,
                        "owner": device.owner_label(),
                    })
                })
                .collect(),
        ))
    }

    /// Driver spellings accepted by the Gateway Browser settings handler.
    pub fn browser_drivers() -> Vec<String> {
        aleph_protocol::browser::BROWSER_DRIVER_WIRE
            .map(str::to_owned)
            .to_vec()
    }

    /// Metadata for the shared messaging channel forms.
    pub fn channel_settings() -> JsonValue {
        use shared_ui_logic::channels::{FieldKind, ALL_CHANNELS};

        let platforms: Vec<_> = ALL_CHANNELS
            .iter()
            .map(|channel| {
                let fields: Vec<_> = channel
                    .fields
                    .iter()
                    .map(|field| {
                        let (kind, min, max) = match field.kind {
                            FieldKind::Text => ("text", None, None),
                            FieldKind::Secret => ("secret", None, None),
                            FieldKind::Url => ("url", None, None),
                            FieldKind::Number { min, max } => ("number", Some(min), Some(max)),
                            FieldKind::Toggle => ("toggle", None, None),
                            FieldKind::TagList => ("tags", None, None),
                            FieldKind::Select => ("select", None, None),
                        };
                        json!({"key": field.key, "label": field.label, "kind": kind,
                    "placeholder": field.placeholder, "help": field.help,
                    "required": field.required, "default_value": field.default_value,
                    "options": field.options, "min": min, "max": max})
                    })
                    .collect();
                json!({"id": channel.id, "name": channel.name, "description": channel.description,
                    "brand_color": channel.brand_color, "icon_svg": channel.icon_svg,
                    "docs_url": channel.docs_url, "fields": fields})
            })
            .collect();
        json!(platforms)
    }

    /// Configurable reranking providers published by the shared UI.
    pub fn reranking_presets() -> JsonValue {
        json!(shared_ui_logic::reranking::RERANK_PRESETS
            .iter()
            .map(|preset| json!({
                "key": preset.key,
                "name": preset.name,
                "color": preset.icon_color,
                "endpoint": preset.default_api_base,
                "model": preset.default_model,
            }))
            .collect::<Vec<_>>())
    }

    /// Configurable Search providers published by the shared protocol.
    pub fn search_presets() -> JsonValue {
        let rows: Vec<_> = aleph_protocol::search::CONFIGURABLE_SEARCH_PROVIDERS
            .iter()
            .map(|preset| {
                json!({
                    "name": preset.name,
                    "label": preset.display_name,
                    "defaultBaseUrl": preset.default_base_url,
                    "needsApiKey": preset.needs_api_key,
                    "needsBaseUrl": preset.needs_base_url,
                    "needsEngineId": preset.needs_engine_id,
                    "supportsEngines": preset.supports_engines,
                    "apiKeyPlaceholder": preset.api_key_placeholder,
                })
            })
            .collect();
        json!(rows)
    }

    /// Runtime dependencies associated with a configured browser driver.
    pub fn browser_required_runtimes(driver: String) -> JsonValue {
        json!(shared_ui_logic::browser_settings::required_runtimes(
            &driver
        ))
    }

    /// Encodes the optional archived-workspace filter.
    pub fn workspace_list_params(include_archived: bool) -> JsonValue {
        json!(aleph_protocol::workspace::WorkspaceListParams { include_archived })
    }

    /// Validates the Core roster and projects rows for the settings view.
    pub fn workspace_rows(result: JsonValue) -> JsonValue {
        serde_json::from_value::<aleph_protocol::workspace::WorkspaceList>(result)
            .map_or(JsonValue::Null, |list| json!(list.workspaces))
    }

    /// Validates and unwraps a Core workspace detail response.
    pub fn workspace_detail(result: JsonValue) -> JsonValue {
        serde_json::from_value::<aleph_protocol::workspace::WorkspaceEnvelope>(result)
            .map_or(JsonValue::Null, |envelope| json!(envelope.workspace))
    }

    /// Encodes the workspace ID used by reads, archives and restores.
    pub fn workspace_ref(id: String) -> JsonValue {
        json!(aleph_protocol::workspace::WorkspaceRef { id })
    }

    /// Encodes metadata for a new workspace.
    pub fn workspace_create_params(
        id: String,
        name: String,
        description: Option<String>,
        icon: Option<String>,
    ) -> JsonValue {
        json!(aleph_protocol::workspace::WorkspaceCreateParams {
            id,
            name,
            description,
            icon
        })
    }

    /// Encodes only the supplied workspace edits.
    pub fn workspace_update_params(
        id: String,
        name: Option<String>,
        description: Option<String>,
        icon: Option<String>,
    ) -> JsonValue {
        json!(aleph_protocol::workspace::WorkspaceUpdateParams {
            id,
            name,
            description,
            icon
        })
    }

    /// Whether the desktop host vetoed sampling on this display.
    pub fn backdrop_blocked() -> bool {
        BACKDROP_BLOCKED.get().is_some()
    }

    pub fn native_artifact_save_available() -> bool {
        ARTIFACT_SAVER.get().is_some()
    }

    pub fn native_export_available() -> bool {
        PANEL_EXPORT_SAVER.get().is_some()
    }

    /// Returns false if the user cancels the native save dialog.
    pub async fn save_native_memory_export(
        content: String,
        format: Option<String>,
    ) -> Result<bool, String> {
        let kind = match format.as_deref() {
            None | Some("json") => PanelExport::Memory,
            Some("markdown") => PanelExport::MemoryMarkdown,
            _ => return Err("Invalid memory export".into()),
        };
        save_panel_export(kind, content.into_bytes()).await
    }

    pub async fn save_native_canvas_export(
        format: String,
        content: String,
    ) -> Result<bool, String> {
        use base64::Engine;
        match format.as_str() {
            "svg" => save_panel_export(PanelExport::CanvasSvg, content.into_bytes()).await,
            "png" if content.len() <= 4 * MAX_PANEL_EXPORT_BYTES.div_ceil(3) => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(content)
                    .map_err(|_| "Invalid PNG encoding")?;
                save_panel_export(PanelExport::CanvasPng, bytes).await
            }
            _ => Err("Invalid Canvas export".into()),
        }
    }

    /// Returns false if the user cancels the native save dialog.
    pub async fn save_native_artifact(session_key: String, id: String) -> Result<bool, String> {
        save_artifact(session_key, id, ArtifactSource::Conversation).await
    }

    /// Save a file from the session archive through the native save dialog.
    pub async fn save_native_archive_attachment(
        session_key: String,
        id: String,
    ) -> Result<bool, String> {
        save_artifact(session_key, id, ArtifactSource::Archive).await
    }

    /// Save a private tray item through the native save dialog.
    pub async fn save_native_tray_item(id: String) -> Result<bool, String> {
        save_artifact(String::new(), id, ArtifactSource::Tray).await
    }

    /// Explain the Gateway policy for transcripts after an unbind.
    pub fn project_channel_unbind_notice() -> String {
        aleph_protocol::projects::UNBIND_KEEPS_TRANSCRIPT_NOTICE.to_owned()
    }

    /// Resolve a project's scope using the same encoding as the Gateway.
    pub fn project_scope_id(project_id: String) -> String {
        aleph_protocol::scope::project_scope_id(&project_id)
    }

    /// Project admitted live and replay trace entries with the shared Panel preset.
    pub fn trace_rows(entries: JsonValue) -> JsonValue {
        use aleph_protocol::{
            present_agent_trace_event_with_preset, AgentTracePresentationPreset,
            AgentTraceReplayEntry,
        };

        let Ok(entries) = serde_json::from_value::<Vec<AgentTraceReplayEntry>>(entries) else {
            return JsonValue::Null;
        };
        JsonValue::Array(
            entries
                .iter()
                .filter_map(|entry| {
                    let row = present_agent_trace_event_with_preset(
                        &entry.event,
                        AgentTracePresentationPreset::PanelTrace,
                    )?;
                    Some(json!({ "step": entry.step, "row": row }))
                })
                .collect(),
        )
    }

    /// Summarize the admitted snapshot before display filters and session grouping.
    pub fn subagent_summary(nodes: JsonValue) -> JsonValue {
        use aleph_protocol::subagent_tree::{summarize, SubagentNode};

        let Ok(nodes) = serde_json::from_value::<Vec<SubagentNode>>(nodes) else {
            return JsonValue::Null;
        };
        json!(summarize(&nodes))
    }

    /// Arrange an admitted subagent snapshot using the shared tree projection.
    pub fn subagent_trees(nodes: JsonValue, sort: String, filter: String) -> JsonValue {
        use aleph_protocol::subagent_tree::{build_tree, summarize, SubagentNode};
        use shared_ui_logic::subagent_tree::{arrange, FilterMode, SortMode};
        use std::collections::BTreeMap;

        let (Some(sort), Some(filter)) = (
            SortMode::ALL.into_iter().find(|mode| mode.label() == sort),
            FilterMode::ALL
                .into_iter()
                .find(|mode| mode.label() == filter),
        ) else {
            return JsonValue::Null;
        };
        let Ok(nodes) = serde_json::from_value::<Vec<SubagentNode>>(nodes) else {
            return JsonValue::Null;
        };
        let mut sessions: BTreeMap<String, Vec<SubagentNode>> = BTreeMap::new();
        for node in nodes {
            sessions
                .entry(node.root_session.clone())
                .or_default()
                .push(node);
        }
        JsonValue::Array(
            sessions
                .into_iter()
                .filter_map(|(session, nodes)| {
                    let roots = arrange(build_tree(&nodes), sort, filter);
                    (!roots.is_empty()).then(|| {
                        json!({ "session": session, "roots": roots, "summary": summarize(&nodes) })
                    })
                })
                .collect(),
        )
    }

    /// Validate a community route using the shared Panel route rules.
    pub fn community_key(path: String) -> Option<String> {
        PanelProjection::explicit_key(&path).map(|key| key.qualified())
    }

    /// Protocol bounds for one complete community module.
    pub fn module_limits() -> JsonValue {
        use aleph_protocol::panel::{PANEL_MODULE_CHUNK_BYTES, PANEL_MODULE_MAX_BYTES};
        json!({ "chunk": PANEL_MODULE_CHUNK_BYTES, "total": PANEL_MODULE_MAX_BYTES })
    }

    /// Confirm the scoped host's returned bytes match the snapshot's SHA-256.
    pub fn verify_module(chunks: Vec<String>, integrity: String) -> bool {
        module_source::verify(&chunks, &integrity)
    }

    /// Check the legacy module ABI identity against the current publication.
    pub fn verify_module_description(description: JsonValue, key: JsonValue) -> bool {
        let Ok(descriptor) = serde_json::from_value::<PanelTabDescriptor>(description) else {
            return false;
        };
        let Ok(expected) = serde_json::from_value::<PanelTabKey>(key) else {
            return false;
        };
        descriptor.api_major == PANEL_UI_API_MAJOR
            && descriptor.key == expected
            && !descriptor.entry.trim().is_empty()
            && !descriptor.label.trim().is_empty()
    }

    /// Validate the complete wire shape, including explicit null fields in v1 replies.
    pub fn valid_delegation_reply(value: JsonValue) -> bool {
        serde_json::from_value::<aleph_protocol::pr_delegation::Reply>(value.clone())
            .and_then(serde_json::to_value)
            .is_ok_and(|reply| reply == value)
    }

    /// The shell's whole view model for one snapshot and one stored layout:
    /// `{ revision, projectGeneration, voiceAvailable, prDelegationAvailable, workspace, tabs, slots, layout, stored, repair, projectionError }`.
    /// `stored` is what the shell writes back to storage.
    pub fn view(
        snapshot: JsonValue,
        stored_layout: Option<String>,
        connection: JsonValue,
    ) -> JsonValue {
        let project_generation = snapshot
            .pointer("/project_context/generation")
            .and_then(JsonValue::as_u64)
            .unwrap_or_default();
        let voice_available = snapshot["voice_available"].as_bool().unwrap_or_default();
        let pr_delegation_available = snapshot["pr_delegation_available"] == true;
        let (projection, projection_error) = project(snapshot, &connection);
        let registry = projection.registry();
        // `restore` forgets retired shell tabs; temporarily unavailable plugin
        // tabs keep their place.
        let restored = restore(stored_layout.as_deref(), &registry);

        let workspace: Vec<JsonValue> = registry.workspace_rows().into_iter().filter_map(|row| {
            use aleph_protocol::workbench::{Availability, PanelPlacement};
            let PanelPlacement::Workspace(spec) = row.placement else { return None };
            if connection["connected"] != true || !connection["workspace_v1"].is_boolean() {
                return None;
            }
            let supported = match spec.availability {
                Availability::Session => true,
                Availability::DesktopIpc => connection["native_browser_workspace"] == true,
                Availability::TrayFeature => connection["workspace_tray"] == true,
            };
            let blocked = !supported && row.status == PanelTabStatus::Enabled;
            Some(json!({
                "id": spec.view_id, "label": row.label, "renderer": spec.renderer,
                "status": if blocked { "disabled" } else { status_name(&row.status) },
                "reason": if blocked { Some("host_unavailable") } else { row.status_detail.as_deref() },
                "documentKind": spec.document_kind, "accepts": spec.accepts, "context": spec.context,
                "availability": spec.availability, "capability": spec.capability, "permissions": row.permissions,
            }))
        }).collect();
        let tabs: Vec<JsonValue> = registry
            .rows()
            .iter()
            .map(|descriptor| {
                json!({
                    "key": descriptor.key.qualified(),
                    "label": descriptor.label,
                    "icon": descriptor.icon,
                    "status": status_name(&descriptor.status),
                    "statusDetail": descriptor.status_detail,
                    "permissions": descriptor.permissions,
                    "sourceKey": descriptor.key,
                    "integrity": registry.asset_integrity(&descriptor.key),
                    "renderer": renderer(&descriptor.key),
                })
            })
            .collect();
        let slots: Vec<JsonValue> = restored
            .slots
            .iter()
            .map(|slot| match slot {
                LayoutSlot::Live(key) => json!({
                    "key": key.qualified(),
                    "state": "live",
                    "renderer": renderer(key),
                }),
                LayoutSlot::Unavailable(key) => json!({
                    "key": key.qualified(),
                    "state": "unavailable",
                    "renderer": renderer(key),
                }),
            })
            .collect();
        let repair = restored.repair.as_ref().map(|repair| match repair {
            LayoutRepair::Corrupt => "corrupt",
            LayoutRepair::UnknownVersion(_) => "unknown_version",
        });

        json!({
            "revision": registry.source_revision(),
            "projectGeneration": project_generation,
            "workspace": workspace,
            "voiceAvailable": projection_error.is_none() && voice_available,
            "prDelegationAvailable": projection_error.is_none() && pr_delegation_available,
            "tabs": tabs,
            "slots": slots,
            "layout": layout_json(&restored.layout),
            "stored": restored.layout.to_json(),
            "repair": repair,
            "projectionError": projection_error,
        })
    }

    /// Storage key for one endpoint and, when the Gateway sent one, the
    /// opaque `subject` from `system.hello`.
    pub fn layout_key(endpoint: String, subject: Option<String>) -> String {
        layout_storage_key(&endpoint, subject.as_deref())
    }

    /// Move a tab one step towards the front (`forward`) or the back.
    pub fn move_tab(stored: String, key: String, forward: bool) -> Option<String> {
        edit(&stored, &key, |layout, key| layout.move_one(key, forward))
    }

    /// Hide or show a tab; hiding the active tab leaves no tab active.
    pub fn set_hidden(stored: String, key: String, hidden: bool) -> Option<String> {
        edit(&stored, &key, |layout, key| layout.set_hidden(key, hidden))
    }

    /// Make a listed, visible tab the active one.
    pub fn select(stored: String, key: String) -> Option<String> {
        edit(&stored, &key, |layout, key| layout.select(key))
    }

    /// Parse only direct chat submissions. The host checks target access.
    pub fn parse_config(input: String) -> JsonValue {
        match prefs::config::parse_config(&input) {
            None => JsonValue::Null,
            Some(Ok(command)) => json!(command),
            Some(Err(error)) => json!({"kind": "error", "message": error.to_string()}),
        }
    }

    /// Apply a validated browser-local change to the current preferences.
    pub fn edit_config(stored: String, input: String) -> Option<String> {
        use prefs::config::{apply_desktop, parse_config, ConfigCommand, Surface};
        let ConfigCommand::Edit {
            target: Surface::Desktop,
            edit,
        } = parse_config(&input)?.ok()?
        else {
            return None;
        };
        let mut current = prefs::restore(Some(&stored)).prefs;
        apply_desktop(&mut current, &edit).ok()?;
        Some(current.to_json())
    }

    /// Personal preferences read from storage:
    /// `{ appearance, keybindings, diffViewMode, workspaceWidth, rightWorkspaceSlot, typingSpeed, stored, repair, theme, fontFactor, density }`.
    /// `stored` is what the shell writes back; `theme` is the `setTheme`
    /// payload and `fontFactor` the host text-size multiplier (`null` for
    /// the default size, which follows the system setting). `blurred` says
    /// whether this renderer draws backdrop blur; without it panes turn more
    /// opaque so text keeps its contrast over the gradient.
    pub fn prefs(stored: Option<String>, blurred: bool) -> JsonValue {
        let restored = prefs::restore(stored.as_deref());
        let prefs = &restored.prefs;
        let backdrop = if blurred {
            Backdrop::Blurred
        } else {
            Backdrop::Unblurred
        };
        // Points require a host measurement. Never project them as a preset.
        let font_factor = match prefs.appearance.text_size() {
            prefs::config::TextSize::Scale(scale) => Some(scale.factor()),
            _ => None,
        };
        let repair = restored.repair.map(|repair| match repair {
            PrefsRepair::Corrupt => "corrupt",
            PrefsRepair::UnknownVersion(_) => "unknown_version",
        });
        json!({
            "appearance": prefs.appearance,
            "keybindings": prefs.keybindings,
            "diffViewMode": prefs.diff_view_mode,
            "workspaceWidth": prefs.workspace_width,
            "rightWorkspaceSlot": prefs.right_workspace_slot,
            "typingSpeed": prefs.typing_speed,
            "stored": prefs.to_json(),
            "repair": repair,
            "theme": theme_tokens(&prefs.appearance, backdrop),
            "fontFactor": font_factor,
            "density": prefs.appearance.density,
        })
    }

    /// Import the existing browser Panel's appearance preferences. Its theme
    /// `mode` and `material` take the same migration as stored round-two
    /// preferences; its sizes are stored as CSS multipliers.
    pub fn legacy_browser_prefs(legacy: JsonValue) -> String {
        let read = |key: &str| legacy.get(key).and_then(JsonValue::as_str);
        let theme: Appearance = serde_json::from_value(json!({
            "mode": legacy.get("mode"),
            "material": legacy.get("material"),
        }))
        .unwrap_or_default();
        PanelPrefs {
            appearance: Appearance {
                font_scale: FontScale::from_storage(read("fontScale")),
                roundness: Roundness::from_storage(read("roundness")),
                density: Density::from_storage(read("density")),
                ..theme
            },
            workspace_width: read("workspaceWidth")
                .and_then(|width| width.parse().ok())
                .and_then(prefs::valid_workspace_width),
            ..PanelPrefs::default()
        }
        .to_json()
    }

    /// Set one appearance axis (`scheme`, `light`, `dark`, `translucency`,
    /// `fontFamily`, `fontSize`, `fontScale`, `roundness`, `density`).
    /// Returns the new stored form, or `None` for an unknown axis or value.
    pub fn set_appearance(stored: String, axis: String, value: String) -> Option<String> {
        let mut prefs = stored_prefs(&stored);
        prefs::set_appearance(&mut prefs, &axis, &value).then(|| prefs.to_json())
    }

    /// Restore appearance defaults while retaining the other device preferences.
    pub fn reset_appearance(stored: String) -> String {
        let mut prefs = stored_prefs(&stored);
        prefs::reset_appearance(&mut prefs);
        prefs.to_json()
    }

    /// The ten altitudes the theme picker offers, light ones first:
    /// `[{ id, name, height, scheme, stops }]`, `stops` top to bottom.
    pub fn altitudes() -> JsonValue {
        let entry = |id: JsonValue, scheme: &str, colors: &AltitudeColors| {
            json!({
                "id": id,
                "name": colors.name,
                "height": colors.height,
                "scheme": scheme,
                "stops": colors.stops,
            })
        };
        let light =
            LightAltitude::ALL.map(|altitude| entry(json!(altitude), "light", altitude.colors()));
        let dark =
            DarkAltitude::ALL.map(|altitude| entry(json!(altitude), "dark", altitude.colors()));
        light.into_iter().chain(dark).collect()
    }

    /// Set the local Chat diff layout. An unknown layout leaves storage untouched.
    pub fn set_diff_view_mode(stored: String, mode: String) -> Option<String> {
        let mut prefs = stored_prefs(&stored);
        prefs.diff_view_mode = shared_ui_logic::transcript::DiffViewMode::parse(&mode)?;
        Some(prefs.to_json())
    }

    /// Store a device-local workspace slot, retaining preferences if the slot is unknown.
    pub fn set_right_workspace_slot(stored: String, slot: String) -> Option<String> {
        let mut prefs = stored_prefs(&stored);
        prefs.right_workspace_slot = Some(serde_json::from_value(JsonValue::String(slot)).ok()?);
        Some(prefs.to_json())
    }

    /// Store a device-local workspace width or restore automatic sizing with `null`.
    pub fn set_workspace_width(stored: String, width: Option<u32>) -> String {
        let mut prefs = stored_prefs(&stored);
        match width {
            None => prefs.workspace_width = None,
            Some(width) => {
                if let Some(width) = prefs::valid_workspace_width(width) {
                    prefs.workspace_width = Some(width);
                }
            }
        }
        prefs.to_json()
    }

    /// Set the device's reveal speed in graphemes per second.
    pub fn set_typing_speed(stored: String, speed: u16) -> Option<String> {
        let mut prefs = stored_prefs(&stored);
        prefs::set_typing_speed(&mut prefs, speed).then(|| prefs.to_json())
    }

    /// Set one command's key: `null` restores the default, `"cleared"`
    /// removes the key, `{ "key": "<text>" }` sets it. Returns the new stored
    /// form, or `None` when `binding` has none of those shapes. Key text is
    /// not checked here; `resolveBindings` reports invalid keys.
    pub fn set_binding(stored: String, command: String, binding: JsonValue) -> Option<String> {
        let binding = if binding.is_null() {
            None
        } else {
            Some(serde_json::from_value::<Binding>(binding).ok()?)
        };
        let mut prefs = stored_prefs(&stored);
        prefs::set_binding(&mut prefs, &command, binding);
        Some(prefs.to_json())
    }

    /// The canonical form of a keystroke (`ctrl+alt+shift+cmd+<key>`), or
    /// `None` when the text is not one. `apple` makes `mod` mean Command.
    pub fn normalize_keystroke(text: String, apple: bool) -> Option<String> {
        normalize(&text, apple)
    }

    /// Match the TUI provider picker, including model and alias searches.
    pub fn matching_chat_providers(result: JsonValue, query: String) -> JsonValue {
        use aleph_protocol::providers::{rank_entries, CatalogResult};
        let Ok(catalog) = serde_json::from_value::<CatalogResult>(result) else {
            return JsonValue::Null;
        };
        json!(rank_entries(&catalog.items, &query)
            .iter()
            .map(|entry| &catalog.items[entry.index].id)
            .collect::<Vec<_>>())
    }

    /// Local commands and device defaults remain available without a connection.
    pub fn chat_actions() -> JsonValue {
        serde_json::json!(aleph_protocol::chat_actions::catalog(&[]))
    }

    /// Each command's effective key, in input order:
    /// `[{ id, key, source, problem }]` with `source` one of
    /// `default|user|cleared` and `problem` `null`, `"invalid"` or
    /// `{ "conflict": <earlier id> }`. A key with a problem does not apply.
    /// `commands` is `[{ id, defaultKey }]`.
    pub fn resolve_bindings(commands: JsonValue, stored: String, apple: bool) -> JsonValue {
        let listed = commands.as_array().cloned().unwrap_or_default();
        let keys: Vec<CommandKey<'_>> = listed
            .iter()
            .map(|command| CommandKey {
                id: text_field(command, "id"),
                default_key: command.get("defaultKey").and_then(JsonValue::as_str),
            })
            .collect();
        let prefs = stored_prefs(&stored);
        let resolved = resolve_bindings(&keys, &prefs.keybindings, |text| normalize(text, apple));
        let rows: Vec<JsonValue> = resolved
            .into_iter()
            .map(|entry| {
                let source = match entry.source {
                    KeySource::Default => "default",
                    KeySource::User => "user",
                    KeySource::Cleared => "cleared",
                };
                let problem = match entry.problem {
                    None => JsonValue::Null,
                    Some(KeyProblem::Invalid) => json!("invalid"),
                    Some(KeyProblem::Conflict(owner)) => json!({ "conflict": owner }),
                };
                json!({ "id": entry.id, "key": entry.key, "source": source, "problem": problem })
            })
            .collect();
        JsonValue::Array(rows)
    }
}

#[module]
/// Builds non-authoritative graph scene data for the shared NSH renderer.
pub struct NebulaModel;

#[module]
impl NebulaModel {
    /// The graph already came through Core; this is presentation data only.
    pub fn scene(graph: JsonValue) -> JsonValue {
        use aleph_protocol::memory_graph::GraphQueryResponse;
        use shared_ui_logic::nebula::{ForceLayout, NebulaIndex};

        let Ok(graph) = serde_json::from_value::<GraphQueryResponse>(graph) else {
            return JsonValue::Null;
        };
        let index = NebulaIndex::new(&graph.nodes, &graph.edges);
        let ids: Vec<_> = graph.nodes.iter().map(|node| node.id.clone()).collect();
        let communities: Vec<_> = graph.nodes.iter().map(|node| node.community_id).collect();
        let mut layout = ForceLayout::new(ids.len(), &index.springs, &communities);
        let mut positions = layout.seed(&ids);
        // Keep work bounded for both the overview and the focused one-hop window.
        for _ in 0..8 {
            layout.step(&mut positions);
        }
        let points: Vec<_> = positions
            .iter()
            .map(|point| {
                let coordinates = [point.x, point.y, point.z];
                coordinates
                    .iter()
                    .all(|coordinate| coordinate.is_finite())
                    .then_some(coordinates)
            })
            .collect();
        fn pair<'a>(a: &'a str, b: &'a str) -> (&'a str, &'a str) {
            if a <= b {
                (a, b)
            } else {
                (b, a)
            }
        }
        let bridges: std::collections::HashSet<_> = graph.bridge_nodes.iter().collect();
        let surprising: std::collections::HashSet<_> = graph
            .surprising_edges
            .iter()
            .map(|(from, to)| pair(from, to))
            .collect();
        let mut edges: Vec<_> = index
            .relations
            .iter()
            .map(|edge| {
                let insight = !surprising.is_empty()
                    && surprising.contains(&pair(&ids[edge.from as usize], &ids[edge.to as usize]));
                let mut value = json!({ "from": edge.from, "to": edge.to, "kind": edge.row.kind });
                if insight {
                    value["surprising"] = json!(true);
                }
                (insight, value)
            })
            .collect();
        edges.sort_by_key(|(insight, _)| !insight);
        let edges: Vec<_> = edges.into_iter().map(|(_, value)| value).collect();
        let mut scene = json!({"points": points, "edges": edges});
        if communities.iter().any(Option::is_some) {
            scene["communities"] = json!(communities);
        }
        if !bridges.is_empty() {
            scene["bridges"] = json!(ids
                .iter()
                .map(|id| bridges.contains(id))
                .collect::<Vec<_>>());
        }
        scene
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_model_binds_flat_answer_frames_and_keeps_text_patches_small() {
        let mut model = ChatModel::new();
        model.reset("s".into());
        model.replace_history(
            json!({"session_key":"s","session_instance":"one","messages":[],"active_run":"r"}),
            JsonValue::Null,
        );
        let event = json!({"topic":"stream.chat_answer","data":{
            "type":"chat_answer","session_key":"s","session_instance":"one","run_id":"r",
            "revision":"1","block":{"catalog_version":2,"id":"estimate","fallback":"total",
                "complete":true,"layout":[{"id":"count"}],"inputs":{},"series":[],
                "components":[{"type":"input","id":"count","label":"Quantity"}]}}});
        let admission =
            json!({"topic":"stream.run_accepted","data":{"run_id":"r","session_key":"s"}});
        let mut replay = ChatModel::new();
        replay.reset("s".into());
        replay.replace_history(
            json!({"session_key":"s","session_instance":"one","messages":[
                {"role":"assistant","content":"total","run_id":"r","source_seq":42}]}),
            JsonValue::Null,
        );
        replay.accept(admission);
        assert_eq!(replay.accept(event.clone())["upsert"], json!([]));
        model.replace_history(
            json!({"session_key":"s","session_instance":"one","messages":[],"live_status_stale":true}),
            JsonValue::Null,
        );
        model.replace_history(
            json!({"session_key":"s","session_instance":"one","messages":[],"active_run":"r"}),
            JsonValue::Null,
        );
        let patch = model.accept(event.clone());
        let row = &patch["upsert"][0];
        assert_eq!(row["kind"], "answer");
        assert_eq!(row["answer"]["block"], event["data"]["block"]);
        assert_eq!(patch["appendOrder"], json!([row["key"]]));
        assert_eq!(model.accept(event)["upsert"], json!([]));
        let text = model.accept(json!({"topic":"stream.response_chunk",
            "data":{"run_id":"r","seq":1,"content":"total"}}));
        assert_eq!(text["upsert"][0]["kind"], "text");
        assert!(!text.to_string().contains("estimate"));
    }

    #[test]
    fn pr_delegation_requires_explicit_published_capability_on_valid_snapshot() {
        let published = |snapshot| {
            PanelModel::view(snapshot, None, JsonValue::Null)["prDelegationAvailable"] == true
        };
        let mut snapshot = json!({"revision":1, "declarations":[]});
        assert!(!published(snapshot.clone()));
        snapshot["pr_delegation_available"] = json!("true");
        assert!(!published(snapshot.clone()));
        snapshot["pr_delegation_available"] = json!(true);
        assert!(published(snapshot.clone()));
        snapshot["declarations"] = JsonValue::Null;
        assert!(!published(snapshot));
    }

    /// `theme.json` declares the Panel's own tokens so classes and `token()`
    /// type-check and show before prefs load; its values must be what the
    /// default appearance produces, or the first frame flashes another theme.
    #[test]
    fn theme_file_matches_the_default_appearance() {
        const APP_TOKENS: [&str; 10] = [
            "ground-1",
            "ground-2",
            "ground-3",
            "ground-4",
            "pane",
            "pane-raised",
            "float",
            "edge",
            "shade",
            "background",
        ];
        let file: serde_json::Value = serde_json::from_str(include_str!("../theme.json")).unwrap();
        let tokens = theme_tokens(&Appearance::default(), Backdrop::Blurred);
        let mut expected = json!({ "light": {}, "dark": {} });
        for scheme in ["light", "dark"] {
            for name in APP_TOKENS {
                expected[scheme][name] = tokens["cssVars"][scheme][name].clone();
            }
        }
        assert_eq!(
            file["cssVars"]["light"], expected["light"],
            "interfaces/panel/theme.json light tokens; expected:\n{expected:#}"
        );
        assert_eq!(file["cssVars"]["dark"], expected["dark"]);
    }

    #[test]
    fn browser_capture_vad_returns_only_the_rust_sample_range() {
        let mut vad = BrowserCaptureVad::new();
        let frame = BrowserCaptureVad::config()["frame_samples"]
            .as_u64()
            .unwrap() as u32;
        for n in 1..=20 {
            assert_eq!(vad.observe(n * frame, 0.5), json!({ "kind": "continue" }));
        }
        assert_eq!(
            vad.finish(),
            json!({ "kind": "seal", "first_sample": 0, "end_sample": 20 * frame, "limit_reached": false })
        );
        assert_eq!(
            BrowserCaptureVad::new().finish(),
            json!({ "kind": "no_speech" })
        );
        assert_eq!(
            BrowserCaptureVad::new().observe(frame + 1, 0.5),
            json!({ "kind": "invalid_input" })
        );
    }

    #[test]
    fn nebula_scene_preserves_similarity_edge_kind() {
        let node =
            |id| json!({"id": id, "path": id, "name": id, "category": "concept", "link_count": 0});
        let scene = NebulaModel::scene(json!({
            "nodes": [{"id": "a", "path": "a", "name": "a", "category": "concept", "link_count": 0, "community_id": 12}, node("b")],
            "bridge_nodes": ["a", "missing"],
            "surprising_edges": [["b", "a"], ["missing", "a"]],
            "edges": [
                {"from": "a", "to": "b", "kind": "refers"},
                {"from": "b", "to": "a", "kind": "related_similarity", "confidence": 0.75},
                {"from": "missing", "to": "a", "kind": "refers"}
            ]
        }));
        assert_eq!(scene["points"].as_array().unwrap().len(), 2);
        let points = scene["points"].as_array().unwrap();
        assert_eq!(points.len(), 2);
        for point in points {
            let position = point.as_array().unwrap();
            assert_eq!(position.len(), 3);
            assert!(position
                .iter()
                .all(|value| value.as_f64().is_some_and(f64::is_finite)));
        }
        assert_eq!(scene["communities"], json!([12, null]));
        assert_eq!(scene["bridges"], json!([true, false]));
        assert_eq!(
            scene["edges"],
            json!([
                {"from": 0, "to": 1, "kind": "refers", "surprising": true},
                {"from": 1, "to": 0, "kind": "related_similarity", "surprising": true}
            ])
        );
    }

    fn community(revision: u64) -> JsonValue {
        json!({
            "revision": revision,
            "declarations": [{
                "descriptor": {
                    "key": { "plugin_id": "community.fixture", "tab_id": "notes" },
                    "label": "Notes",
                    "icon": "note",
                    "order": 5,
                    "entry": "./tabs/community.fixture/1.0.0/notes.js",
                    "api_major": PANEL_UI_API_MAJOR,
                    "trust": "trusted",
                    "permissions": [],
                    "status": "enabled",
                    "status_detail": null
                },
                "origin": "community",
                "plugin_version": "1.0.0",
                "asset_integrity": format!("sha256-{}", "A".repeat(43) + "="),
                "public_base": "./tabs/",
                "source_revision": revision
            }],
            "project_context": { "project_id": null, "generation": 0 }
        })
    }

    #[test]
    fn shell_modules_lead_and_community_tabs_use_the_dom_renderer() {
        let view = PanelModel::view(community(3), None, JsonValue::Null);
        assert_eq!(view["projectionError"], JsonValue::Null);
        assert_eq!(view["revision"], 3);
        let slots: Vec<(String, String)> = view["slots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|slot| {
                (
                    slot["key"].as_str().unwrap().to_owned(),
                    slot["renderer"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        assert_eq!(
            slots,
            vec![
                ("aleph:overview".to_owned(), "tsx".to_owned()),
                ("aleph:chat".to_owned(), "tsx".to_owned()),
                ("community.fixture:notes".to_owned(), "dom".to_owned()),
            ]
        );
        assert_eq!(view["layout"]["active"], "aleph:overview");
    }

    #[test]
    fn only_an_enabled_and_valid_nebula_declaration_mounts() {
        let mut snapshot = community(3);
        let declaration = &mut snapshot["declarations"][0];
        declaration["origin"] = json!("builtin");
        declaration["public_base"] = json!("shell/");
        declaration["asset_integrity"] = JsonValue::Null;
        declaration["descriptor"]["key"] =
            json!({ "plugin_id": "aleph", "tab_id": "memory-nebula" });
        declaration["descriptor"]["entry"] = json!("shell/memory-nebula");
        declaration["descriptor"]["trust"] = json!("verified");
        let has_nebula = |view: &JsonValue| {
            view["slots"].as_array().unwrap().iter().any(|slot| {
                slot["key"] == "aleph:memory-nebula"
                    && slot["state"] == "live"
                    && slot["renderer"] == "tsx"
            })
        };
        let view = PanelModel::view(snapshot.clone(), None, JsonValue::Null);
        assert_eq!(view["projectionError"], JsonValue::Null);
        assert!(has_nebula(&view));
        let stored = view["stored"].as_str().unwrap().to_owned();
        assert!(!has_nebula(&PanelModel::view(
            JsonValue::Null,
            Some(stored.clone()),
            JsonValue::Null
        )));
        snapshot["declarations"][0]["descriptor"]["status"] = json!("disabled");
        let view = PanelModel::view(snapshot.clone(), Some(stored.clone()), JsonValue::Null);
        assert_eq!(view["projectionError"], JsonValue::Null);
        assert!(!has_nebula(&view));
        snapshot["declarations"][0]["descriptor"]["trust"] = json!("trusted");
        let view = PanelModel::view(snapshot, Some(stored), JsonValue::Null);
        assert_eq!(view["projectionError"], "unacceptable_trust");
        assert!(!has_nebula(&view));
    }

    #[test]
    fn retired_voice_tab_is_removed_without_losing_core_availability() {
        let blank = PanelModel::view(JsonValue::Null, None, JsonValue::Null);
        assert_eq!(blank["voiceAvailable"], false);

        let stored = json!({
            "version": 1,
            "order": [
                { "plugin_id": "aleph", "tab_id": "voice" },
                { "plugin_id": "aleph", "tab_id": "chat" },
                { "plugin_id": "community.fixture", "tab_id": "voice" }
            ],
            "hidden": [{ "plugin_id": "aleph", "tab_id": "voice" }],
            "active": { "plugin_id": "aleph", "tab_id": "voice" }
        });
        let mut snapshot = community(3);
        let declaration = &mut snapshot["declarations"][0];
        declaration["origin"] = json!("builtin");
        declaration["public_base"] = json!("shell/");
        declaration["asset_integrity"] = JsonValue::Null;
        declaration["descriptor"]["key"] = json!({ "plugin_id": "aleph", "tab_id": "voice" });
        declaration["descriptor"]["entry"] = json!("shell/voice");
        declaration["descriptor"]["trust"] = json!("verified");
        assert_eq!(
            PanelModel::view(snapshot.clone(), None, JsonValue::Null)["voiceAvailable"],
            false
        );

        snapshot["voice_available"] = json!(true);
        let view = PanelModel::view(snapshot, Some(stored.to_string()), JsonValue::Null);
        assert_eq!(view["voiceAvailable"], true);
        assert_eq!(view["layout"]["active"], "aleph:chat");
        let persisted: PanelLayout =
            serde_json::from_str(view["stored"].as_str().unwrap()).unwrap();
        assert!(!persisted
            .order
            .iter()
            .chain(&persisted.hidden)
            .any(is_retired_tab));
        for list in [&view["slots"], &view["tabs"]] {
            assert!(!list
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["key"] == "aleph:voice"));
        }
        assert!(view["slots"].as_array().unwrap().iter().any(|slot| {
            slot["key"] == "community.fixture:voice" && slot["state"] == "unavailable"
        }));
        assert_eq!(
            PanelModel::view(json!({ "voice_available": true }), None, JsonValue::Null)
                ["voiceAvailable"],
            false
        );
    }

    #[test]
    fn workspace_negotiated_rows_respect_connection_and_revocation() {
        let mut rows = aleph_protocol::workbench::legacy_workspace_declarations();
        for row in &mut rows {
            row.source_revision = 4;
        }
        rows[0].descriptor.status = PanelTabStatus::Disabled;
        rows[0].descriptor.status_detail = Some("revoked".into());
        let snapshot =
            json!({"revision": 4, "declarations": rows, "project_context": {"generation": 2}});
        let mut state = json!({"workspace_v1": true, "connected": true, "workspace_tray": true, "generation": 2});
        let project = |state: &JsonValue| PanelModel::view(snapshot.clone(), None, state.clone());
        let view = project(&state);
        assert_eq!(view["projectionError"], JsonValue::Null);
        let workspace = view["workspace"].as_array().unwrap();
        assert_eq!(workspace.len(), 8);
        let row = |id: &str| workspace.iter().find(|row| row["id"] == id).unwrap();
        assert_eq!(row("files")["reason"], "revoked");
        assert_eq!(row("files")["status"], "disabled");
        assert_eq!(row("browser")["status"], "disabled");
        assert_eq!(row("tray")["status"], "enabled");
        state["workspace_v1"] = json!(false);
        assert_eq!(project(&state)["projectionError"], "unexpected_workspace");
        state["workspace_v1"] = json!(true);
        state["generation"] = json!(3);
        assert_eq!(project(&state)["projectionError"], "stale_project");
        state["generation"] = json!(2);
        state["revision"] = json!(5);
        assert_eq!(project(&state)["projectionError"], "stale_snapshot");
        assert_eq!(project(&state)["workspace"], json!([]));
    }

    #[test]
    fn retired_main_tab_cannot_hide_an_invalid_workspace() {
        let mut snapshot = community(0);
        let rows = aleph_protocol::workbench::legacy_workspace_declarations();
        snapshot["declarations"]
            .as_array_mut()
            .unwrap()
            .push(json!(rows[0]));
        let view = PanelModel::view(snapshot.clone(), None, JsonValue::Null);
        assert_eq!(view["projectionError"], JsonValue::Null);
        assert_eq!(
            view["slots"].as_array().unwrap().len(),
            SHELL_MODULES.len() + 1
        );

        snapshot["declarations"][1]["descriptor"]["key"]["tab_id"] = json!("sessions");
        let rejected = PanelModel::view(snapshot, None, JsonValue::Null);
        assert_eq!(rejected["projectionError"], "invalid_entry");
        assert_eq!(
            rejected["slots"].as_array().unwrap().len(),
            SHELL_MODULES.len()
        );
    }

    #[test]
    fn rejected_snapshot_keeps_only_the_shell_and_reports_why() {
        let mut bad = community(3);
        bad["declarations"][0]["source_revision"] = json!(2);
        let view = PanelModel::view(bad, None, JsonValue::Null);
        assert_eq!(view["projectionError"], "revision_mismatch");
        assert_eq!(view["slots"].as_array().unwrap().len(), SHELL_MODULES.len());

        let view = PanelModel::view(json!({ "nope": true }), None, JsonValue::Null);
        assert_eq!(view["projectionError"], "invalid_snapshot");
    }

    #[test]
    fn a_stored_tab_that_disappears_stays_unavailable() {
        let first = PanelModel::view(community(3), None, JsonValue::Null);
        let stored = first["stored"].as_str().unwrap().to_owned();
        let view = PanelModel::view(JsonValue::Null, Some(stored), JsonValue::Null);
        let notes = view["slots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|slot| slot["key"] == "community.fixture:notes")
            .unwrap()
            .clone();
        assert_eq!(notes["state"], "unavailable");
        assert_eq!(
            view["layout"]["order"].as_array().unwrap().last(),
            Some(&notes["key"])
        );
    }

    #[test]
    fn retired_sessions_tab_is_removed_from_a_saved_layout() {
        let view = PanelModel::view(JsonValue::Null, None, JsonValue::Null);
        let mut stored: PanelLayout =
            serde_json::from_str(view["stored"].as_str().unwrap()).unwrap();
        let sessions = parse_key("aleph:sessions").unwrap();
        let chat = parse_key("aleph:chat").unwrap();
        stored.order.insert(0, sessions.clone());
        stored.hidden = vec![sessions.clone(), chat];
        stored.active = Some(sessions);
        let view = PanelModel::view(JsonValue::Null, Some(stored.to_json()), JsonValue::Null);
        assert_eq!(
            view["layout"]["order"],
            json!(["aleph:overview", "aleph:chat"])
        );
        assert_eq!(view["layout"]["active"], "aleph:overview");
        assert_eq!(view["layout"]["hidden"], json!(["aleph:chat"]));
        assert!(view["slots"]
            .as_array()
            .unwrap()
            .iter()
            .all(|slot| slot["key"] != "aleph:sessions"));
    }

    #[test]
    fn legacy_capabilities_tab_is_forgotten_when_restoring_layout() {
        let retired = json!({ "plugin_id": "aleph", "tab_id": "capabilities" });
        let community = json!({ "plugin_id": "community.fixture", "tab_id": "capabilities" });
        let sessions = json!({ "plugin_id": "aleph", "tab_id": "sessions" });
        for hidden in [vec![], vec![retired.clone()]] {
            let stored = json!({
                "version": 1,
                "order": [retired, community, sessions],
                "hidden": hidden,
                "active": retired,
            });
            let view = PanelModel::view(JsonValue::Null, Some(stored.to_string()), JsonValue::Null);
            assert_eq!(view["layout"]["active"], "aleph:overview");
            assert_eq!(
                view["layout"]["order"],
                json!([
                    "community.fixture:capabilities",
                    "aleph:overview",
                    "aleph:chat"
                ])
            );
            assert_eq!(view["layout"]["hidden"], json!([]));
            assert_eq!(
                view["slots"][0],
                json!({ "key": "community.fixture:capabilities", "state": "unavailable", "renderer": "dom" })
            );
            assert!(
                view["slots"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|slot| slot["key"] != "aleph:capabilities"
                        && slot["key"] != "aleph:sessions")
            );
            let saved: JsonValue = serde_json::from_str(view["stored"].as_str().unwrap()).unwrap();
            assert!(saved["order"].as_array().unwrap().contains(&community));
            assert!(!saved["order"].as_array().unwrap().contains(&retired));
            assert!(!saved["order"].as_array().unwrap().contains(&sessions));
            assert_eq!(saved["hidden"], json!([]));
            assert_eq!(
                saved["active"],
                json!({ "plugin_id": "aleph", "tab_id": "overview" })
            );
        }
    }

    #[test]
    fn edits_round_trip_through_the_stored_form() {
        let view = PanelModel::view(JsonValue::Null, None, JsonValue::Null);
        let stored = view["stored"].as_str().unwrap().to_owned();
        let moved = PanelModel::move_tab(stored, "aleph:chat".into(), true).unwrap();
        let hidden = PanelModel::set_hidden(moved, "aleph:overview".into(), true).unwrap();
        let view = PanelModel::view(JsonValue::Null, Some(hidden.clone()), JsonValue::Null);
        assert_eq!(
            view["layout"]["order"],
            json!(["aleph:chat", "aleph:overview"])
        );
        assert_eq!(view["layout"]["hidden"], json!(["aleph:overview"]));
        assert_eq!(view["layout"]["active"], "aleph:chat");
        // The first tab cannot move further forward and the last one cannot
        // move further back; a retired key is not in the order at all.
        assert_eq!(
            PanelModel::move_tab(hidden.clone(), "aleph:chat".into(), true),
            None
        );
        assert_eq!(
            PanelModel::move_tab(hidden.clone(), "aleph:overview".into(), false),
            None
        );
        assert_eq!(
            PanelModel::move_tab(hidden.clone(), "aleph:sessions".into(), false),
            None
        );

        assert_eq!(
            PanelModel::select(hidden.clone(), "aleph:overview".into()),
            None
        );
        assert_eq!(PanelModel::select(hidden.clone(), "no-colon".into()), None);
        assert_eq!(
            PanelModel::select("{".into(), "aleph:sessions".into()),
            None
        );
    }

    #[test]
    fn layout_key_includes_the_subject_only_when_present() {
        assert_eq!(
            PanelModel::layout_key("local".into(), Some("ab".into())),
            "aleph.panel.layout.v1:local:ab"
        );
        assert_eq!(
            PanelModel::layout_key("local".into(), None),
            "aleph.panel.layout.v1:local"
        );
    }

    fn default_stored() -> String {
        PanelPrefs::default().to_json()
    }

    #[test]
    fn prefs_config_desktop_edits_do_not_touch_other_preferences() {
        let initial = PanelPrefs::default().to_json();
        let edited =
            PanelModel::edit_config(initial.clone(), "/config font desktop size 17".into())
                .unwrap();
        let edited =
            PanelModel::edit_config(edited, "/config theme panel dark andromeda".into()).unwrap();
        let restored = prefs::restore(Some(&edited)).prefs;
        assert_eq!(restored.appearance.font_size, Some(17));
        assert_eq!(restored.appearance.scheme, prefs::appearance::Scheme::Dark);
        assert_eq!(restored.keybindings, PanelPrefs::default().keybindings);
        assert!(PanelModel::edit_config(initial, "/config theme tui jade".into()).is_none());
    }

    #[test]
    fn prefs_config_commands_have_a_flat_tagged_envelope() {
        let parse = |input: &str| PanelModel::parse_config(input.to_owned());
        assert_eq!(parse("/configuration"), JsonValue::Null);
        assert_eq!(parse("/config"), json!({"kind":"list"}));
        assert_eq!(
            parse("/config font tui"),
            json!({"kind":"query","target":"tui","category":"font"})
        );
        assert_eq!(
            parse("/config font tui reopen"),
            json!({"kind":"reopenTui"})
        );
        assert_eq!(
            parse("/config fond panel size 14"),
            json!({"kind":"edit","target":"desktop","edit":{"kind":"size","value":{"kind":"points","value":14}}})
        );
        let error = parse("/config theme desktop dark sunrise");
        assert_eq!(error["kind"], "error");
        assert!(error["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()));
    }

    #[test]
    fn prefs_explicit_default_scale_is_distinct_from_system() {
        let stored =
            PanelModel::set_appearance(default_stored(), "fontScale".into(), "default".into())
                .unwrap();
        assert_eq!(
            PanelModel::prefs(Some(stored.clone()), true)["fontFactor"],
            1.0
        );
        let stored = PanelModel::set_appearance(stored, "fontSize".into(), "13".into()).unwrap();
        let prefs = PanelModel::prefs(Some(stored), true);
        assert_eq!(prefs["appearance"]["fontSize"], 13);
        assert_eq!(prefs["fontFactor"], JsonValue::Null);
    }

    #[test]
    fn prefs_of_nothing_is_default() {
        let prefs = PanelModel::prefs(None, true);
        assert_eq!(prefs["repair"], JsonValue::Null);
        assert_eq!(prefs["stored"], default_stored());
        assert_eq!(prefs["appearance"]["scheme"], "system");
        assert_eq!(prefs["appearance"]["light"], "cloudLine");
        assert_eq!(prefs["appearance"]["dark"], "andromeda");
        assert_eq!(prefs["fontFactor"], JsonValue::Null);
        assert_eq!(prefs["density"], "compact");
        assert!(prefs["theme"]["cssVars"]["dark"]["primary"].is_string());
        // Without backdrop blur the same preferences give more opaque panes.
        let unblurred = PanelModel::prefs(None, false);
        assert_eq!(unblurred["stored"], prefs["stored"]);
        assert_ne!(
            unblurred["theme"]["cssVars"]["dark"]["pane"],
            prefs["theme"]["cssVars"]["dark"]["pane"]
        );

        let corrupt = PanelModel::prefs(Some("{".into()), true);
        assert_eq!(corrupt["repair"], "corrupt");
        assert_eq!(corrupt["stored"], default_stored());
    }

    #[test]
    fn legacy_browser_preferences_use_existing_storage_values() {
        let stored = PanelModel::legacy_browser_prefs(json!({
            "mode": "glass",
            "accent": "ocean",
            "fontScale": "1.25",
            "roundness": "0",
            "density": "1.25",
            "workspaceWidth": "380",
        }));
        let imported = PanelModel::prefs(Some(stored), true);
        assert_eq!(imported["appearance"]["scheme"], "dark");
        assert_eq!(imported["appearance"]["dark"], "pleiades");
        assert_eq!(imported["appearance"]["translucency"], "clear");
        assert_eq!(imported["appearance"]["roundness"], "sharp");
        assert_eq!(imported["density"], "spacious");
        assert_eq!(imported["fontFactor"], 1.25);
        assert_eq!(imported["workspaceWidth"], 380);
        assert_eq!(imported["keybindings"], json!({}));
        assert_eq!(
            PanelModel::legacy_browser_prefs(json!({"accent": "unknown", "fontScale": 2})),
            default_stored(),
        );
    }

    #[test]
    fn set_appearance_rejects_unknown_axis() {
        let stored =
            PanelModel::set_appearance(default_stored(), "dark".into(), "orionNebula".into())
                .expect("known axis");
        let view = PanelModel::prefs(Some(stored.clone()), true);
        assert_eq!(view["appearance"]["dark"], "orionNebula");
        let orion = Appearance {
            dark: DarkAltitude::OrionNebula,
            ..Appearance::default()
        };
        assert_eq!(view["theme"], theme_tokens(&orion, Backdrop::Blurred));
        for (axis, value) in [
            ("accent", "ocean"),
            ("light", "andromeda"),
            ("fontScale", "huge"),
        ] {
            assert_eq!(
                PanelModel::set_appearance(stored.clone(), axis.into(), value.into()),
                None,
                "{axis}={value}"
            );
        }
    }

    #[test]
    fn altitudes_list_three_light_then_seven_dark() {
        let altitudes = PanelModel::altitudes();
        let list = altitudes.as_array().expect("a list");
        let schemes: Vec<_> = list
            .iter()
            .map(|entry| entry["scheme"].as_str().unwrap())
            .collect();
        assert_eq!(
            schemes,
            [["light"; 3].as_slice(), ["dark"; 7].as_slice()].concat()
        );
        assert_eq!(list[0]["id"], "sunrise");
        assert_eq!(list[9]["id"], "edgeOfLight");
        assert_eq!(list[9]["stops"][3], "#000B29");
        // Every id is accepted back by the matching axis.
        for entry in list {
            let axis = entry["scheme"].as_str().unwrap();
            let id = entry["id"].as_str().unwrap();
            assert!(PanelModel::set_appearance(default_stored(), axis.into(), id.into()).is_some());
        }
    }

    #[test]
    fn set_binding_null_restores_default() {
        let cleared =
            PanelModel::set_binding(default_stored(), "shell.palette".into(), json!("cleared"))
                .expect("cleared is a binding");
        assert_ne!(cleared, default_stored());
        let keyed =
            PanelModel::set_binding(cleared, "shell.palette".into(), json!({ "key": "mod+j" }))
                .expect("a key is a binding");
        assert_eq!(
            PanelModel::prefs(Some(keyed.clone()), true)["keybindings"]["shell.palette"]["key"],
            "mod+j"
        );
        let restored =
            PanelModel::set_binding(keyed.clone(), "shell.palette".into(), JsonValue::Null);
        assert_eq!(restored.as_deref(), Some(default_stored().as_str()));
        assert_eq!(
            PanelModel::set_binding(keyed, "shell.palette".into(), json!(42)),
            None
        );
    }

    #[test]
    fn normalize_treats_mod_as_cmd_on_apple() {
        let apple = PanelModel::normalize_keystroke("mod+K".into(), true);
        assert!(apple.is_some());
        assert_eq!(apple, PanelModel::normalize_keystroke("cmd+k".into(), true));
        assert_ne!(
            apple,
            PanelModel::normalize_keystroke("mod+k".into(), false)
        );
        assert_eq!(PanelModel::normalize_keystroke("mod+".into(), true), None);
    }

    #[test]
    fn resolve_reports_conflict_and_invalid() {
        let commands = json!([
            { "id": "shell.palette", "defaultKey": "mod+k" },
            { "id": "shell.settings", "defaultKey": "mod+," },
            { "id": "shell.reconnect" },
        ]);
        let stored = PanelModel::set_binding(
            default_stored(),
            "shell.settings".into(),
            json!({ "key": "cmd+K" }),
        )
        .and_then(|stored| {
            PanelModel::set_binding(
                stored,
                "shell.reconnect".into(),
                json!({ "key": "not a key" }),
            )
        })
        .expect("bindings apply");
        let rows = PanelModel::resolve_bindings(commands, stored, true);
        assert_eq!(rows[0]["key"], "cmd+k");
        assert_eq!(rows[0]["source"], "default");
        assert_eq!(rows[0]["problem"], JsonValue::Null);
        assert_eq!(rows[1]["source"], "user");
        assert_eq!(rows[1]["problem"], json!({ "conflict": "shell.palette" }));
        assert_eq!(rows[2]["key"], JsonValue::Null);
        assert_eq!(rows[2]["problem"], "invalid");
    }
}
