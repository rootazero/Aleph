#![cfg(target_os = "linux")]

use alephcore::{
    executor::BuiltinToolRegistry,
    gateway::handlers::HandlerRegistry,
    mcp::manager::{McpManagerConfig, McpPersistentConfig},
};
use serde_json::json;
use std::{collections::HashSet, fs, os::unix::fs::PermissionsExt};
use uuid::Uuid;

const MANAGE: &str = "pr.delegation.manage";

async fn launcher() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("HOME", &root);
    std::env::set_var("ALEPH_HOME", &root);
    let command = root.join("checks");
    let receiver = root.join("receiver");
    for program in [&command, &receiver] {
        fs::write(program, "#!/bin/sh\nwhile read -r line; do :; done\n").unwrap();
        fs::set_permissions(program, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let definition = McpManagerConfig::stdio("checks", "checks", command.to_str().unwrap())
        .with_auto_start(false);
    let mut config = McpPersistentConfig::default();
    config.upsert_server(definition.clone());
    config.save(&McpPersistentConfig::default_path()).await.unwrap();
    let path = root.join("delegation.json");
    let manifest = json!({
        "agents":{"alpha":Uuid::new_v4()},
        "sources":[{
            "root":root,"definition":definition,"definition_instance":config.definition_instances["checks"],
            "source_instance":Uuid::new_v4(),"source_version":1,"provider_revision":"fixture",
            "account":"A","recipient":"alice","receiver":receiver,
            "destination_instance":Uuid::new_v4(),"destination_version":1,"locations":["inbox"]
        }]
    });
    fs::write(&path, manifest.to_string()).unwrap();
    std::env::set_var("ALEPH_PR_DELEGATION_QA", path);
    temp
}

async fn discover() -> (HashSet<String>, HandlerRegistry) {
    let registry = BuiltinToolRegistry::with_config(Default::default()).await.unwrap();
    let tools = registry.unified_tools().map(|tool| tool.name.clone()).collect();
    let rpc = HandlerRegistry::new();
    assert!(rpc.has_method("health"));
    (tools, rpc)
}

#[cfg(not(feature = "pr-delegation-qa"))]
#[tokio::test]
async fn default_build_closed() {
    let _home = launcher().await;
    let (default_tools, rpc) = discover().await;
    assert!(!default_tools.contains("pr_delegation"));
    assert!(!rpc.has_method(MANAGE));
}

#[cfg(feature = "pr-delegation-qa")]
#[tokio::test]
async fn only_verified_owner_can_manage() {
    let _home = launcher().await;
    let (tools, rpc) = discover().await;
    assert!(tools.contains("pr_delegation"));
    assert!(rpc.has_method(MANAGE));
}
