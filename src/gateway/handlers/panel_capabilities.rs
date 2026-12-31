use aleph_protocol::memory_graph::{GRAPH_MUTATE_NOTE_METHOD, NEBULA_TAB_ID};
use aleph_protocol::panel::{
    PanelModuleChunk, PanelModuleChunkRequest, PanelTabDescriptor, PanelTabKey, PanelTabStatus,
    PanelUiCapabilityDeclaration, PanelUiCapabilityOrigin, PanelUiCapabilitySnapshot,
    PanelUiContextSnapshot, PanelUiTrust, PANEL_BUILTIN_NAMESPACE, PANEL_MODULE_CHUNK_BYTES,
    PANEL_MODULE_CHUNK_METHOD, PANEL_PROJECT_SELECT_METHOD, PANEL_UI_API_MAJOR,
    PANEL_UI_CAPABILITY_SNAPSHOT_METHOD,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;

use crate::extension::panel_publication::PanelAssetIdentity;
use crate::gateway::handlers::plugins::get_extension_manager;
use crate::gateway::panel_project_context::PanelRequestContext;
use crate::gateway::protocol::{
    JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, PERMISSION_DENIED,
};

fn with_builtin_shell_tab(
    mut snapshot: PanelUiCapabilitySnapshot,
    tab_id: &str,
    label: &str,
    icon: &str,
    permissions: &[&str],
) -> PanelUiCapabilitySnapshot {
    let key = PanelTabKey {
        plugin_id: PANEL_BUILTIN_NAMESPACE.into(),
        tab_id: tab_id.into(),
    };
    if snapshot
        .declarations
        .iter()
        .any(|tab| tab.descriptor.key == key)
    {
        return snapshot;
    }
    snapshot.declarations.push(PanelUiCapabilityDeclaration {
        descriptor: PanelTabDescriptor {
            placement: aleph_protocol::workbench::PanelPlacement::MainTab,
            key,
            label: label.into(),
            icon: icon.into(),
            order: 0,
            entry: format!("shell/{tab_id}"),
            api_major: PANEL_UI_API_MAJOR,
            trust: PanelUiTrust::Verified,
            permissions: permissions
                .iter()
                .map(|method| (*method).to_owned())
                .collect(),
            status: PanelTabStatus::Enabled,
            status_detail: None,
        },
        origin: PanelUiCapabilityOrigin::BuiltIn,
        plugin_version: env!("CARGO_PKG_VERSION").into(),
        asset_integrity: None,
        public_base: "shell/".into(),
        source_revision: snapshot.revision,
    });
    snapshot
}

pub(crate) fn project_memory_nebula(
    result: &mut serde_json::Value,
    mutation_mounted: bool,
    raw_delete_mounted: bool,
) {
    project_declaration(result, |snapshot| {
        let permissions: &[&str] = match (mutation_mounted, raw_delete_mounted) {
            (true, true) => &[GRAPH_MUTATE_NOTE_METHOD, "memory.delete"],
            (true, false) => &[GRAPH_MUTATE_NOTE_METHOD],
            (false, true) => &["memory.delete"],
            (false, false) => &[],
        };
        with_builtin_shell_tab(
            snapshot,
            NEBULA_TAB_ID,
            "Memory Nebula",
            "network",
            permissions,
        )
    });
}

pub(crate) fn project_agents(result: &mut serde_json::Value) {
    project_declaration(result, |snapshot| {
        with_builtin_shell_tab(snapshot, "agents", "Agents", "bot", &[])
    });
}

pub(crate) fn project_teams(result: &mut serde_json::Value) {
    project_declaration(result, |snapshot| {
        with_builtin_shell_tab(snapshot, "teams", "Teams", "users", &[])
    });
}

pub(crate) fn project_projects(result: &mut serde_json::Value) {
    project_declaration(result, |snapshot| {
        with_builtin_shell_tab(snapshot, "projects", "Projects", "folder", &[])
    });
}

pub(crate) const TERMINAL_PANEL_METHODS: &[&str] = &[
    aleph_protocol::pty::PTY_LIST_METHOD,
    "pty.history",
    "pty.spawn",
    "pty.attach",
    "pty.input",
    "pty.resize",
    "pty.close",
];

pub(crate) fn project_terminal(result: &mut serde_json::Value) {
    project_declaration(result, |snapshot| {
        with_builtin_shell_tab(
            snapshot,
            "terminal",
            "Terminal",
            "terminal",
            TERMINAL_PANEL_METHODS,
        )
    });
}

/// Preserve the outer RPC result, including any flattened project selection.
fn project_declaration(
    result: &mut serde_json::Value,
    project: impl FnOnce(PanelUiCapabilitySnapshot) -> PanelUiCapabilitySnapshot,
) {
    let Ok(snapshot) = serde_json::from_value::<PanelUiCapabilitySnapshot>(result.clone()) else {
        return;
    };
    let count = snapshot.declarations.len();
    let projected = project(snapshot);
    if let Some(declaration) = projected.declarations.get(count) {
        if let (Some(declarations), Ok(value)) = (
            result
                .get_mut("declarations")
                .and_then(serde_json::Value::as_array_mut),
            serde_json::to_value(declaration),
        ) {
            declarations.push(value);
        }
    }
}

pub(crate) fn project_workspace(
    result: &mut serde_json::Value,
    caller: &crate::gateway::panel_project_context::PanelCallerContext,
    mounted: impl Fn(&str) -> bool,
) {
    use aleph_protocol::workbench::{negotiated_workspace_declarations, PanelPlacement, ViewId};
    if !caller.workspace_v1() || !caller.has_verified_principal() {
        return;
    }
    let Some(revision) = result["revision"].as_u64() else {
        return;
    };
    let Some(rows) = result["declarations"].as_array_mut() else {
        return;
    };
    let mut workspace = negotiated_workspace_declarations(
        caller.workspace_sheet_v1,
        caller.workspace_design_v1,
        caller.workspace_document_v1,
        caller.workspace_trade_v1,
        caller.catalog.v1,
    );
    for row in &mut workspace {
        row.source_revision = revision;
        let descriptor = &mut row.descriptor;
        let PanelPlacement::Workspace(spec) = &descriptor.placement else {
            continue;
        };
        let (method, available) = match spec.view_id {
            ViewId::DesignDraft => {
                if mounted("workbench.create") && mounted("canvas.apply") {
                    descriptor.permissions.push("workbench.create".into());
                }
                (
                    "workbench.list",
                    mounted("canvas.get") && mounted("canvas.list"),
                )
            }
            ViewId::Catalog => {
                if mounted("workbench.apply")
                    && mounted("workbench.receipt")
                    && mounted("workbench.review")
                {
                    descriptor.permissions.push("workbench.apply".into());
                    descriptor.permissions.push("workbench.review".into());
                    if caller.admits_chat_answer && mounted("workbench.create") {
                        descriptor.permissions.push("workbench.create".into());
                    }
                }
                ("workbench.list", mounted("workbench.get"))
            }
            ViewId::Trade => {
                if mounted("workbench.trade") && mounted("workbench.receipt") {
                    descriptor.permissions.push("workbench.trade".into());
                }
                ("workbench.list", mounted("workbench.get"))
            }
            ViewId::Sheet | ViewId::Document => {
                if mounted("workbench.receipt") {
                    for method in [
                        "workbench.apply",
                        "workbench.create",
                        "workbench.import",
                        "workbench.export",
                    ] {
                        if mounted(method) {
                            descriptor.permissions.push(method.into());
                        }
                    }
                }
                ("workbench.list", mounted("workbench.get"))
            }
            ViewId::Files => ("artifacts.summary", true),
            ViewId::Canvas => ("canvas.list", true),
            ViewId::Research => ("research.list", true),
            ViewId::Browser => (
                aleph_protocol::browser_workspace::BROWSER_WORKSPACE_METHOD,
                caller.desktop_ipc,
            ),
            ViewId::Design => (
                aleph_protocol::browser_live::DESIGN_PREVIEW_METHOD,
                caller.desktop_ipc,
            ),
            ViewId::Tray => (
                aleph_protocol::workspace_tray::METHOD,
                caller.workspace_tray,
            ),
            ViewId::Activity => ("subagent.tree", true),
            ViewId::Approvals => ("exec.approvals.pending", true),
        };
        if !available || !mounted(method) {
            descriptor.status = PanelTabStatus::Disabled;
            descriptor.permissions.clear();
            descriptor.status_detail = Some(
                if !available {
                    "connection_unavailable"
                } else {
                    "method_unavailable"
                }
                .into(),
            );
        }
    }
    if let Ok(serde_json::Value::Array(values)) = serde_json::to_value(workspace) {
        rows.extend(values);
    }
}

/// Return the canonical Panel capability snapshot in the existing JSON-RPC envelope.
pub fn snapshot_response(
    request: JsonRpcRequest,
    snapshot: PanelUiCapabilitySnapshot,
) -> JsonRpcResponse {
    match serde_json::to_value(snapshot) {
        Ok(result) => JsonRpcResponse::success(request.id, result),
        Err(error) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to serialize {PANEL_UI_CAPABILITY_SNAPSHOT_METHOD}: {error}"),
        ),
    }
}

/// Read the canonical snapshot once and expose it through the existing `/ws` RPC plane.
pub async fn handle(request: JsonRpcRequest) -> JsonRpcResponse {
    if !valid_snapshot_params(&request) {
        return denied(request);
    }
    let manager = match get_extension_manager() {
        Ok(manager) => manager,
        // The shared accessor has no request id; answer with ours so the
        // caller can correlate the failure instead of timing out.
        Err(response) => {
            return JsonRpcResponse {
                id: request.id,
                ..response
            }
        }
    };
    snapshot_response(request, manager.panel_ui_capability_snapshot())
}

/// Selection requires explicit, nullable project_id; omission cannot mean clear.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectParams {
    #[serde(deserialize_with = "Option::deserialize")]
    project_id: Option<String>,
    #[serde(rename = "idempotency_key")]
    _idempotency_key: Option<String>,
}

pub(crate) fn is_context_method(method: &str) -> bool {
    matches!(
        method,
        PANEL_PROJECT_SELECT_METHOD
            | PANEL_UI_CAPABILITY_SNAPSHOT_METHOD
            | PANEL_MODULE_CHUNK_METHOD
    )
}

fn denied(request: JsonRpcRequest) -> JsonRpcResponse {
    JsonRpcResponse::error(request.id, PERMISSION_DENIED, "denied")
}

/// The request-only registry has no authenticated Panel identity.
pub async fn handle_scoped(request: JsonRpcRequest) -> JsonRpcResponse {
    denied(request)
}

fn module_chunk(request: JsonRpcRequest, context: &PanelRequestContext) -> JsonRpcResponse {
    if !context.caller.has_verified_principal() {
        return denied(request);
    }
    let Ok(params) = serde_json::from_value::<PanelModuleChunkRequest>(
        request.params.clone().unwrap_or(serde_json::Value::Null),
    ) else {
        return denied(request);
    };
    let Ok(resolved) = context.selector.resolve(&context.caller) else {
        return denied(request);
    };
    if resolved.selection.generation != params.project_generation {
        return denied(request);
    }
    let Ok(manager) = get_extension_manager() else {
        return denied(request);
    };
    let snapshot = manager.panel_ui_capability_snapshot_for(&resolved.visibility);
    if snapshot.revision != params.revision {
        return denied(request);
    }
    let Some(declaration) = snapshot.declarations.iter().find(|declaration| {
        declaration.origin == PanelUiCapabilityOrigin::Community
            && declaration.descriptor.key == params.key
    }) else {
        return denied(request);
    };
    let Ok(asset) = manager.panel_ui_asset(
        &PanelAssetIdentity::from_declaration(declaration),
        &declaration.descriptor.entry,
        &resolved.visibility,
    ) else {
        return denied(request);
    };
    let end = params
        .offset
        .saturating_add(PANEL_MODULE_CHUNK_BYTES)
        .min(asset.bytes.len());
    let Some(bytes) = asset
        .bytes
        .get(params.offset..end)
        .filter(|bytes| !bytes.is_empty())
    else {
        return denied(request);
    };
    let chunk = PanelModuleChunk {
        bytes_base64: STANDARD.encode(bytes),
        offset: params.offset,
        next_offset: end,
        size: asset.bytes.len(),
    };
    JsonRpcResponse::success(request.id, serde_json::json!(chunk))
}

pub(crate) async fn handle_with_context(
    request: JsonRpcRequest,
    context: &PanelRequestContext,
) -> JsonRpcResponse {
    if request.method == PANEL_MODULE_CHUNK_METHOD {
        return module_chunk(request, context);
    }
    if request.method == PANEL_PROJECT_SELECT_METHOD {
        let Ok(params) = serde_json::from_value::<SelectParams>(
            request.params.clone().unwrap_or(serde_json::Value::Null),
        ) else {
            return denied(request);
        };
        return match context.selector.select(&context.caller, params.project_id) {
            Ok(selection) => JsonRpcResponse::success(request.id, serde_json::json!(selection)),
            Err(_) => denied(request),
        };
    }
    if !valid_snapshot_params(&request) {
        return denied(request);
    }
    let Ok(resolved) = context.selector.resolve(&context.caller) else {
        return denied(request);
    };
    let manager = match get_extension_manager() {
        Ok(manager) => manager,
        // The shared accessor has no request id; answer with ours so the
        // caller can correlate the failure instead of timing out.
        Err(response) => {
            return JsonRpcResponse {
                id: request.id,
                ..response
            }
        }
    };
    let snapshot = PanelUiContextSnapshot {
        snapshot: manager.panel_ui_capability_snapshot_for(&resolved.visibility),
        project_context: resolved.selection,
    };
    match serde_json::to_value(snapshot) {
        Ok(result) => JsonRpcResponse::success(request.id, result),
        Err(_) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            "Panel snapshot serialization failed",
        ),
    }
}

fn valid_snapshot_params(request: &JsonRpcRequest) -> bool {
    match request.params.as_ref() {
        None | Some(serde_json::Value::Null) => true,
        Some(serde_json::Value::Object(params)) => params.is_empty(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use aleph_protocol::panel::PanelUiCapabilitySnapshot;
    use serde_json::json;

    use super::snapshot_response;

    #[test]
    fn workspace_negotiation_matrix() {
        use crate::gateway::panel_project_context::PanelCallerContext;
        use aleph_protocol::system_hello::{negotiate_features, Feature};
        for client in [false, true] {
            for core in [false, true] {
                let features = |new: bool| {
                    if new {
                        vec![Feature::WorkspaceTray, Feature::WorkspaceV1]
                    } else {
                        vec![Feature::WorkspaceTray]
                    }
                };
                let granted = negotiate_features(&features(client), &features(core));
                let caller = PanelCallerContext::local_owner().with_features(&granted);
                let mut result = json!({"revision": 7, "declarations": [], "project_context": {"generation": 3, "project_id": null}});
                super::project_workspace(&mut result, &caller, |_| true);
                let both_new = client && core;
                let rows = result["declarations"].as_array().unwrap();
                let legacy_wire_count = rows
                    .iter()
                    .filter(|row| {
                        matches!(
                            row["descriptor"]["view_id"].as_str(),
                            Some(
                                "files"
                                    | "canvas"
                                    | "research"
                                    | "browser"
                                    | "design"
                                    | "tray"
                                    | "activity"
                                    | "approvals"
                            )
                        )
                    })
                    .count();
                assert_eq!(
                    rows.iter().any(|r| r["descriptor"]["view_id"] == "sheet"),
                    false
                );
                assert_eq!(legacy_wire_count, if both_new { 8 } else { 0 });
                assert_eq!(result["project_context"]["generation"], 3);
                if both_new {
                    for row in rows {
                        let descriptor = &row["descriptor"];
                        let local_only =
                            matches!(descriptor["view_id"].as_str(), Some("browser" | "design"));
                        assert_eq!(
                            descriptor["status"],
                            if local_only { "disabled" } else { "enabled" }
                        );
                    }
                }
                assert!(rows.iter().all(|row| row["source_revision"] == 7));
            }
        }
    }

    #[tokio::test]
    async fn agent_directory_is_published_only_for_the_mounted_handler() {
        use crate::gateway::handlers::HandlerRegistry;

        let snapshot = JsonRpcRequest::with_id("panel.capabilities.snapshot", None, json!(42));
        let list = JsonRpcRequest::with_id("agents.list", None, json!(43));
        let mut registry = HandlerRegistry::new();
        registry.register("panel.capabilities.snapshot", |request| async move {
            JsonRpcResponse::success(request.id, json!({"revision": 19, "declarations": []}))
        });
        let fallback = registry.handle(&list).await;
        assert_eq!(fallback.error.unwrap().code, super::INTERNAL_ERROR);
        let unmounted = registry.handle(&snapshot).await.result.unwrap();
        assert!(!unmounted["declarations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| { value["descriptor"]["key"]["tab_id"] == "agents" }));

        registry.register("agents.list", |request| async move {
            JsonRpcResponse::success(request.id, json!({"agents": [{"id": "main"}]}))
        });
        assert_eq!(
            registry.handle(&list).await.result.unwrap()["agents"][0]["id"],
            "main"
        );
        let mounted: PanelUiCapabilitySnapshot =
            serde_json::from_value(registry.handle(&snapshot).await.result.unwrap()).unwrap();
        assert!(mounted
            .declarations
            .iter()
            .any(|value| { value.descriptor.key.qualified() == "aleph:agents" }));
    }

    #[tokio::test]
    async fn nebula_publication_tracks_mounted_reads() {
        use crate::gateway::handlers::HandlerRegistry;

        let request = JsonRpcRequest::with_id("panel.capabilities.snapshot", None, json!(43));
        let mut registry = HandlerRegistry::new();
        registry.register("panel.capabilities.snapshot", |request| async move {
            JsonRpcResponse::success(request.id, json!({"revision": 19, "declarations": []}))
        });
        for method in ["graph.query", "graph.search"] {
            registry.register(method, |request| async move {
                JsonRpcResponse::success(request.id, json!({}))
            });
        }
        let incomplete: PanelUiCapabilitySnapshot =
            serde_json::from_value(registry.handle(&request).await.result.unwrap()).unwrap();
        assert_eq!(incomplete.revision, 19);
        assert!(!incomplete
            .declarations
            .iter()
            .any(|value| value.descriptor.key.qualified() == "aleph:memory-nebula"));

        registry.register("graph.node_detail", |request| async move {
            JsonRpcResponse::success(request.id, json!({}))
        });
        let mounted = registry.handle(&request).await.result.unwrap();
        assert_eq!(mounted["revision"], 19);
        let snapshot: PanelUiCapabilitySnapshot = serde_json::from_value(mounted).unwrap();
        shared_ui_logic::panel::projection::PanelProjection::from_snapshot(snapshot.clone())
            .expect("the published declaration must be admissible by the Panel");
        let declaration = snapshot
            .declarations
            .iter()
            .find(|value| value.descriptor.key.qualified() == "aleph:memory-nebula")
            .expect("the mounted graph handlers must publish Memory Nebula");
        assert_eq!(declaration.source_revision, 19);
        assert_eq!(
            declaration.descriptor.status,
            aleph_protocol::panel::PanelTabStatus::Enabled
        );
        assert_eq!(
            declaration.origin,
            aleph_protocol::panel::PanelUiCapabilityOrigin::BuiltIn
        );

        let selection = json!({"project_id": "project-a", "generation": 4});
        let mut contextual = json!({
            "revision": 19, "declarations": [], "project_context": selection,
        });
        super::project_memory_nebula(&mut contextual, false, false);
        assert_eq!(contextual["project_context"], selection);
        assert_eq!(
            contextual["declarations"],
            serde_json::to_value([declaration]).unwrap()
        );
        assert!(declaration.descriptor.permissions.is_empty());

        for (method, expected) in [
            ("memory.delete", vec!["memory.delete"]),
            (
                aleph_protocol::memory_graph::GRAPH_MUTATE_NOTE_METHOD,
                vec![
                    aleph_protocol::memory_graph::GRAPH_MUTATE_NOTE_METHOD,
                    "memory.delete",
                ],
            ),
        ] {
            registry.register(method, |request| async move {
                JsonRpcResponse::success(request.id, json!({}))
            });
            let snapshot: PanelUiCapabilitySnapshot =
                serde_json::from_value(registry.handle(&request).await.result.unwrap()).unwrap();
            let memory = snapshot
                .declarations
                .iter()
                .find(|declaration| declaration.descriptor.key.qualified() == "aleph:memory-nebula")
                .expect("the Memory tab remains available");
            assert_eq!(memory.descriptor.permissions, expected);
        }
    }

    #[tokio::test]
    async fn terminal_is_published_only_for_operator_with_all_handlers_mounted() {
        use crate::gateway::caller_identity::with_caller_identity;
        use crate::gateway::handlers::HandlerRegistry;

        let request = JsonRpcRequest::with_id("panel.capabilities.snapshot", None, json!(42));
        let mut registry = HandlerRegistry::new();
        registry.register("panel.capabilities.snapshot", |request| async move {
            JsonRpcResponse::success(request.id, json!({"revision": 19, "declarations": []}))
        });
        async fn terminal_tab(
            registry: &HandlerRegistry,
            request: &JsonRpcRequest,
            role: &str,
        ) -> Option<aleph_protocol::panel::PanelUiCapabilityDeclaration> {
            let response = with_caller_identity(
                Some(role.to_owned()),
                None,
                false,
                None,
                registry.handle(request),
            )
            .await;
            let snapshot: PanelUiCapabilitySnapshot =
                serde_json::from_value(response.result.unwrap()).unwrap();
            snapshot
                .declarations
                .into_iter()
                .find(|value| value.descriptor.key.qualified() == "aleph:terminal")
        }
        assert!(terminal_tab(&registry, &request, "operator")
            .await
            .is_none());
        for &method in super::TERMINAL_PANEL_METHODS {
            registry.register(method, |request| async move {
                JsonRpcResponse::success(request.id, json!({}))
            });
        }
        assert!(terminal_tab(&registry, &request, "member").await.is_none());
        let terminal = terminal_tab(&registry, &request, "operator").await.unwrap();
        assert_eq!(
            terminal.descriptor.permissions,
            super::TERMINAL_PANEL_METHODS
        );
        assert!(registry.unregister("pty.attach"));
        assert!(terminal_tab(&registry, &request, "operator")
            .await
            .is_none());
    }

    use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse};

    #[test]
    fn response_result_is_exactly_the_shared_snapshot_shape() {
        let snapshot = PanelUiCapabilitySnapshot::new(7, Vec::new());
        let request = JsonRpcRequest::with_id("panel.capabilities.snapshot", None, json!(41));

        let response = snapshot_response(request, snapshot.clone());
        let result = response.result.expect("snapshot query must succeed");
        let decoded: PanelUiCapabilitySnapshot =
            serde_json::from_value(result).expect("result must be a PanelUiCapabilitySnapshot");

        assert_eq!(decoded, snapshot);
        assert!(response.error.is_none());
    }

    #[test]
    fn empty_snapshot_is_a_successful_value() {
        let snapshot = PanelUiCapabilitySnapshot::new(0, Vec::new());
        let response = snapshot_response(
            JsonRpcRequest::with_id("panel.capabilities.snapshot", None, json!(42)),
            snapshot,
        );

        assert!(response.result.is_some());
        assert!(response.error.is_none());
    }
}

#[test]
fn workbench_catalog_create_requires_chat_answer_and_mounted_methods() {
    use crate::gateway::panel_project_context::PanelCallerContext;
    use aleph_protocol::system_hello::Feature::*;
    use serde_json::json;

    let required = [
        WorkspaceV1,
        WorkspaceCatalogV1,
        WorkspaceCatalogV2,
        LiveEvents,
        ChatTranscript,
    ];
    let methods = [
        "workbench.list",
        "workbench.get",
        "workbench.apply",
        "workbench.review",
        "workbench.receipt",
        "workbench.create",
    ];
    let project = |caller: &PanelCallerContext, missing: &str| {
        let mut snapshot = json!({"revision": 1, "declarations": []});
        project_workspace(&mut snapshot, caller, |method| {
            methods.contains(&method) && method != missing
        });
        snapshot["declarations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| &row["descriptor"])
            .find(|view| view["view_id"] == "catalog")
            .cloned()
    };
    assert!(project(&PanelCallerContext::default().with_features(&required), "").is_none());
    let mut desktop = PanelCallerContext::local_owner();
    desktop.desktop_ipc = true;
    for caller in [
        desktop,
        PanelCallerContext::authenticated(Some("member".into()), Some("device".into())),
    ] {
        let full = caller.clone().with_features(&required);
        let view = project(&full, "").unwrap();
        assert_eq!(view["status"], "enabled");
        assert_eq!(
            view["permissions"],
            json!(["workbench.apply", "workbench.review", "workbench.create"])
        );
        let legacy = json!(["workbench.apply", "workbench.review"]);
        for missing in &required {
            let mut features = required.to_vec();
            features.retain(|feature| feature != missing);
            features.push(WorkspaceSheetV1);
            let view = project(&full.clone().with_features(&features), "");
            if matches!(missing, WorkspaceV1 | WorkspaceCatalogV1) {
                assert!(view.is_none());
            } else {
                assert_eq!(view.unwrap()["permissions"], legacy, "{missing:?}");
            }
        }
        for missing in methods {
            let view = project(&full, missing).unwrap();
            let expected = if missing == "workbench.create" {
                legacy.clone()
            } else {
                json!([])
            };
            assert_eq!(view["permissions"], expected, "{missing}");
            assert_eq!(
                view["status"] == "disabled",
                matches!(missing, "workbench.list" | "workbench.get")
            );
        }
    }
}

#[test]
fn workbench_read_only_projection_does_not_offer_mutations() {
    use crate::gateway::panel_project_context::PanelCallerContext;
    use aleph_protocol::system_hello::Feature;
    let caller = PanelCallerContext::local_owner().with_features(&[
        Feature::WorkspaceV1,
        Feature::WorkspaceSheetV1,
        Feature::WorkspaceTradeV1,
        Feature::WorkspaceCatalogV1,
    ]);
    let mut snapshot = serde_json::json!({"revision": 1, "declarations": []});
    project_workspace(&mut snapshot, &caller, |method| {
        matches!(method, "workbench.get" | "workbench.list")
    });
    for id in ["sheet", "trade", "catalog"] {
        let view = snapshot["declarations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["descriptor"]["view_id"] == id)
            .unwrap();
        assert_eq!(view["descriptor"]["status"], "enabled");
        assert_eq!(view["descriptor"]["permissions"], serde_json::json!([]));
    }
}

#[test]
fn workbench_sheet_requires_both_features_and_a_live_capability() {
    use crate::gateway::panel_project_context::PanelCallerContext;
    use aleph_protocol::system_hello::Feature::{
        WorkspaceDesignV1, WorkspaceSheetV1, WorkspaceTradeV1, WorkspaceV1,
    };
    for (features, count) in [
        (vec![], 0),
        (vec![WorkspaceSheetV1], 0),
        (vec![WorkspaceTradeV1], 0),
        (vec![WorkspaceV1, WorkspaceTradeV1], 9),
        (vec![WorkspaceDesignV1], 0),
        (vec![WorkspaceV1, WorkspaceDesignV1], 9),
        (vec![WorkspaceV1, WorkspaceSheetV1, WorkspaceDesignV1], 10),
        (vec![WorkspaceV1], 8),
        (vec![WorkspaceV1, WorkspaceSheetV1], 9),
    ] {
        for live in [false, true] {
            let caller = PanelCallerContext::local_owner().with_features(&features);
            let mut snapshot = serde_json::json!({"revision": 1, "declarations": []});
            project_workspace(&mut snapshot, &caller, |method| {
                method != "workbench.list" || live
            });
            let rows = snapshot["declarations"].as_array().unwrap();
            assert_eq!(rows.len(), count);
            if count > 8 && features.contains(&WorkspaceDesignV1) {
                let design = &rows[count - 1]["descriptor"];
                assert_eq!(design["view_id"], "design_draft");
                assert_eq!(design["status"], if live { "enabled" } else { "disabled" });
            }
            if count > 8 && features.contains(&WorkspaceTradeV1) {
                let trade = &rows[8]["descriptor"];
                assert_eq!(trade["view_id"], "trade");
                assert_eq!(trade["document_kind"], "simulation");
                assert_eq!(trade["status"], if live { "enabled" } else { "disabled" });
            }
            if count > 8 && features.contains(&WorkspaceSheetV1) {
                let sheet = &rows[8]["descriptor"];
                assert_eq!(sheet["view_id"], "sheet");
                assert_eq!(sheet["status"], if live { "enabled" } else { "disabled" });
                assert_eq!(
                    sheet["permissions"].as_array().unwrap().len(),
                    if live { 4 } else { 0 }
                );
            }
        }
    }
}
