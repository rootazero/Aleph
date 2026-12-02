//! A Claude Code plugin's declared server count and mounted MCP definitions
//! must agree on which commands are admitted and the paths they resolve to.

use std::path::{Path, PathBuf};

use crate::discovery::DiscoveryConfig;
use crate::extension::{ExtensionConfig, ExtensionManager, PluginInfo};
use crate::mcp::manager::test_support::ManagerFixture;

async fn attached_manager(dir: &Path) -> (ExtensionManager, ManagerFixture) {
    let manager = ExtensionManager::new(ExtensionConfig {
        discovery: DiscoveryConfig {
            working_dir: dir.to_path_buf(),
            scan_claude_dirs: false,
            scan_project_dirs: false,
            max_upward_depth: 0,
            claude_home_override: None,
        },
        plugins_config_path: Some(dir.join("plugins.toml")),
        extra_plugin_parents: vec![crate::discovery::ProjectPluginParent {
            project_root: dir.to_path_buf(),
            dir: dir.join("plugins"),
        }],
    })
    .await
    .unwrap();
    let fixture = ManagerFixture::new([]);
    manager.set_mcp_handle(fixture.handle.clone());
    (manager, fixture)
}

/// A Claude Code plugin with NO `aleph` block. `manifest_extra` is spliced
/// into `plugin.json` (e.g. an inline `mcpServers`); `mcp_json` is written to
/// `<root>/.mcp.json` when given. Returns the plugin root.
fn write_cc_plugin(dir: &Path, id: &str, manifest_extra: &str, mcp_json: Option<&str>) -> PathBuf {
    let root = dir.join("plugins").join(id);
    std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
    std::fs::write(
        root.join(".claude-plugin/plugin.json"),
        format!(r#"{{"name":"{id}"{manifest_extra}}}"#),
    )
    .unwrap();
    if let Some(body) = mcp_json {
        std::fs::write(root.join(".mcp.json"), body).unwrap();
    }
    root
}

fn row<'a>(info: &'a [PluginInfo], id: &str) -> &'a PluginInfo {
    info.iter()
        .find(|p| p.name == id)
        .unwrap_or_else(|| panic!("no row for {id}: {info:?}"))
}

async fn plugin_row(manager: &ExtensionManager, id: &str) -> PluginInfo {
    row(&manager.get_plugin_info().await, id).clone()
}

async fn assert_counted_and_registered(
    manager: &ExtensionManager,
    fixture: &ManagerFixture,
    id: &str,
    definitions: &[(&str, &str)],
) {
    let row = plugin_row(manager, id).await;
    assert_eq!(row.kind, "mcp", "{row:?}");
    assert_eq!(row.status, "loaded", "{row:?}");
    assert_eq!(row.mcp_servers_count, definitions.len(), "{row:?}");
    assert_eq!(
        fixture.handle.list_servers().await.unwrap().len(),
        definitions.len()
    );
    let owner = manager
        .get_plugin_record(id)
        .await
        .unwrap()
        .instance_key()
        .runtime_key();
    for (server, command) in definitions {
        let server_id = crate::extension::mcp_config::plugin_server_id(&owner, server);
        let definition = fixture
            .handle
            .get_status(&server_id)
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("missing passive definition for {server_id}"));
        assert_eq!(definition.config.command.as_deref(), Some(*command));
        assert!(fixture
            .handle
            .get_binding(&server_id)
            .await
            .unwrap()
            .is_none());
    }
}

#[tokio::test]
async fn a_bare_command_is_counted_and_registered_as_a_bare_command() {
    let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
    let tmp = tempfile::tempdir().unwrap();
    write_cc_plugin(
        tmp.path(),
        "p415-bare",
        "",
        Some(r#"{"mcpServers":{"srv":{"command":"qa-nonexistent-mcp-binary-9f3a"}}}"#),
    );
    let (manager, fixture) = attached_manager(tmp.path()).await;
    manager.load_all().await.unwrap();

    assert_counted_and_registered(
        &manager,
        &fixture,
        "p415-bare",
        &[("srv", "qa-nonexistent-mcp-binary-9f3a")],
    )
    .await;
}

/// An absolute interpreter anywhere is the normal Claude Code shape (P2.11's
/// fixture uses `sys.executable`). Count it and preserve the absolute command.
#[tokio::test]
async fn an_absolute_command_outside_the_root_is_counted_and_registered() {
    let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
    let tmp = tempfile::tempdir().unwrap();
    // "Absolute" is platform-relative (`Path::is_absolute`): a rooted `/x`
    // is not absolute on Windows and would be root-prefixed, then refused.
    #[cfg(unix)]
    let abs = "/nonexistent-p415/qa-abs-bin";
    #[cfg(windows)]
    let abs = r"C:\nonexistent-p415\qa-abs-bin.exe";
    let body = serde_json::json!({"mcpServers":{"srv":{"command":abs,"args":["x"]}}});
    write_cc_plugin(tmp.path(), "p415-abs", "", Some(&body.to_string()));
    let (manager, fixture) = attached_manager(tmp.path()).await;
    manager.load_all().await.unwrap();

    assert_counted_and_registered(&manager, &fixture, "p415-abs", &[("srv", abs)]).await;
}

/// A relative command and a `${…_PLUGIN_ROOT}` command are resolved against
/// the plugin root before the definitions reach the provider manager.
#[tokio::test]
async fn a_relative_or_rooted_command_inside_the_root_is_counted_and_registered_from_the_root() {
    let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = write_cc_plugin(
        tmp.path(),
        "p415-rel",
        "",
        Some(
            r#"{"mcpServers":{
                "rel":{"command":"./server.js"},
                "rooted":{"command":"${ALEPH_PLUGIN_ROOT}/bin/../server.js"}
            }}"#,
        ),
    );
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::write(root.join("server.js"), "fixture\n").unwrap();
    let resolved = std::fs::canonicalize(root.join("server.js")).unwrap();
    let resolved = resolved.to_str().unwrap();

    let (manager, fixture) = attached_manager(tmp.path()).await;
    manager.load_all().await.unwrap();

    assert_counted_and_registered(
        &manager,
        &fixture,
        "p415-rel",
        &[("rel", resolved), ("rooted", resolved)],
    )
    .await;
}

/// The inline `mcpServers` object in `plugin.json` (two of Anthropic's own
/// plugins) reaches the manager even when there is no `<root>/.mcp.json`.
#[tokio::test]
async fn an_inline_mcp_servers_object_is_counted_and_registered() {
    let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
    let tmp = tempfile::tempdir().unwrap();
    write_cc_plugin(
        tmp.path(),
        "p415-inline",
        r#","mcpServers":{"srv":{"command":"qa-nonexistent-mcp-binary-9f3a"}}"#,
        None,
    );
    let (manager, fixture) = attached_manager(tmp.path()).await;
    manager.load_all().await.unwrap();

    assert_counted_and_registered(
        &manager,
        &fixture,
        "p415-inline",
        &[("srv", "qa-nonexistent-mcp-binary-9f3a")],
    )
    .await;
}

/// `${CLAUDE_PLUGIN_ROOT}/../outside.js` names a file that exists — outside
/// the root. The row gives the reason and the manager receives no definition.
#[tokio::test]
async fn a_root_variable_that_climbs_out_is_refused_on_both_faces_and_the_row_says_why() {
    let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
    let tmp = tempfile::tempdir().unwrap();
    write_cc_plugin(
        tmp.path(),
        "p415-escape",
        "",
        Some(r#"{"mcpServers":{"sneaky":{"command":"${CLAUDE_PLUGIN_ROOT}/../outside.js"}}}"#),
    );
    std::fs::write(tmp.path().join("plugins/outside.js"), "#!/bin/sh\n").unwrap();

    let (manager, fixture) = attached_manager(tmp.path()).await;
    manager.load_all().await.unwrap();

    let row = plugin_row(&manager, "p415-escape").await;
    assert_eq!(row.mcp_servers_count, 0, "count face: {row:?}");
    assert_eq!(row.status, "error", "{row:?}");
    let detail = row.error.clone().unwrap_or_default();
    assert!(
        detail.contains("'sneaky'") && detail.contains("outside the plugin root"),
        "the row must name the server and the reason: {detail}"
    );
    assert!(fixture.handle.list_servers().await.unwrap().is_empty());
    assert!(
        manager
            .scope_steps("p415-escape")
            .is_none_or(|steps| !steps.contains(&"mcp_server")),
        "mount must refuse the declaration"
    );
}

/// The kind is derived from `plugin.json` AND the `.mcp.json` beside it, and
/// the manifest cache is keyed on `plugin.json`. A `.mcp.json` added after the
/// first load must be reflected in the row and the definitions on reload.
#[tokio::test]
async fn a_dot_mcp_json_added_after_the_first_load_is_counted_and_registered_on_reload() {
    let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = write_cc_plugin(tmp.path(), "p415-late", "", None);
    let (manager, fixture) = attached_manager(tmp.path()).await;
    manager.load_all().await.unwrap();
    let before = row(&manager.get_plugin_info().await, "p415-late").clone();
    assert_eq!(
        (before.kind.as_str(), before.mcp_servers_count),
        ("static", 0)
    );

    std::fs::write(
        root.join(".mcp.json"),
        r#"{"mcpServers":{"srv":{"command":"qa-nonexistent-mcp-binary-9f3a"}}}"#,
    )
    .unwrap();
    manager.reload().await.unwrap();

    assert_counted_and_registered(
        &manager,
        &fixture,
        "p415-late",
        &[("srv", "qa-nonexistent-mcp-binary-9f3a")],
    )
    .await;
}

/// An explicit non-`mcp` runtime never starts servers, so the row counts none
/// of the servers it declares — and says why, instead of counting what will
/// never run.
#[tokio::test]
async fn an_explicit_non_mcp_runtime_counts_no_servers_and_says_why() {
    let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
    let tmp = tempfile::tempdir().unwrap();
    write_cc_plugin(
        tmp.path(),
        "p415-static",
        r#","aleph":{"runtime":"static"}"#,
        Some(r#"{"mcpServers":{"srv":{"command":"qa-nonexistent-mcp-binary-9f3a"}}}"#),
    );
    let (manager, fixture) = attached_manager(tmp.path()).await;
    manager.load_all().await.unwrap();

    let row = plugin_row(&manager, "p415-static").await;
    assert_eq!(row.kind, "static", "{row:?}");
    assert_eq!(row.mcp_servers_count, 0, "count face: {row:?}");
    assert_eq!(row.status, "loaded", "{row:?}");
    assert!(fixture.handle.list_servers().await.unwrap().is_empty());
    let detail = row.error.clone().unwrap_or_default();
    assert!(
        detail.contains("1 MCP server") && detail.contains("`static`"),
        "the row must say why the declared server is not counted: {row:?}"
    );
    assert!(
        manager
            .scope_steps("p415-static")
            .is_some_and(|steps| !steps.contains(&"mcp_server")),
        "a non-mcp runtime started a server"
    );
}
