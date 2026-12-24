//! Unit tests for the registry free functions (`parse_caller_agent_id`).
#![allow(unused_imports)]

use super::free_fns::*;
use super::*;

use super::parse_caller_agent_id;

// Regression for BUG-1: a naive `.split(':').next()` returned the literal
// namespace prefix `"agent"`, silently misrouting all per-agent state
// (RememberTool wrote to `agents/agent/MEMORY.md` while readers used
// `agents/<id>/MEMORY.md`). These cases lock the canonical key parser as
// the single source of truth.

#[test]
fn extracts_agent_id_from_main_key() {
    assert_eq!(parse_caller_agent_id("agent:main:main", "fallback"), "main");
    assert_eq!(parse_caller_agent_id("agent:work:main", "fallback"), "work");
}

#[test]
fn extracts_agent_id_from_dm_key() {
    assert_eq!(
        parse_caller_agent_id("agent:assistant:dm:user1", "fallback"),
        "assistant"
    );
    assert_eq!(
        parse_caller_agent_id("agent:assistant:telegram:dm:user1", "fallback"),
        "assistant"
    );
    assert_eq!(
        parse_caller_agent_id("agent:assistant:peer:user1", "fallback"),
        "assistant"
    );
}

#[test]
fn extracts_agent_id_from_group_and_task_keys() {
    assert_eq!(
        parse_caller_agent_id("agent:codev:discord:group:guild456", "fallback"),
        "codev"
    );
    assert_eq!(
        parse_caller_agent_id("agent:scheduler:cron:daily-summary", "fallback"),
        "scheduler"
    );
}

#[test]
fn returns_fallback_for_garbage_or_empty() {
    assert_eq!(parse_caller_agent_id("", "fallback"), "fallback");
    assert_eq!(parse_caller_agent_id("not-a-session-key", "main"), "main");
    // missing trailing component -> parse fails -> fallback.
    assert_eq!(parse_caller_agent_id("agent:", "main"), "main");
}

#[test]
fn never_returns_literal_agent_namespace_prefix() {
    // The historical bug returned the literal "agent" string from
    // `.split(':').next()`. Every realistic key form must yield the
    // actual agent_id, not the namespace prefix.
    for key in [
        "agent:main:main",
        "agent:work:main",
        "agent:assistant:dm:user1",
        "agent:scheduler:webhook:hook-1",
        "agent:rust-bot:slack:channel:c123",
    ] {
        let id = parse_caller_agent_id(key, "fallback");
        assert_ne!(
            id, "agent",
            "regression: key {key} parsed to namespace prefix instead of agent_id"
        );
    }
}

/// The registry is constructed once, at boot, where no turn context exists —
/// so the agent id it bakes into `flag_user_correction` is always the base
/// agent. Corrections are namespaced per agent and `FeedbackDistill` reads one
/// agent's corpus at a time, so until the identity was resolved at dispatch
/// every correction a non-base agent recorded landed where that agent's
/// distillation never looks.
#[tokio::test]
async fn flag_user_correction_files_under_the_turns_agent_not_the_boot_agent() {
    use crate::executor::builtin_registry::{BuiltinToolConfig, BuiltinToolRegistry};
    use crate::executor::tool_registry::ToolRegistry;
    use crate::memory::runtime::{MemoryRuntime, MemoryRuntimeConfig, MemoryServicesConfig};
    use crate::memory::store::raw_memory::RawMemoryStore;
    use crate::routing::SessionKey;
    use crate::sync_primitives::Arc;
    use crate::tools::turn_context::{TurnContext, TURN_CONTEXT};

    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let raw_dir = tempfile::tempdir().unwrap();
    let raw_store = Arc::new(
        crate::memory::store::markdown::MarkdownSessionStore::new(raw_dir.path())
            .await
            .unwrap(),
    );
    let runtime = MemoryRuntime::new(
        MemoryRuntimeConfig {
            metadata_path: raw_dir.path().join("metadata.db"),
            note_memory_dir: raw_dir.path().join("notes"),
            retrieval_tuning: Default::default(),
        },
        Arc::new(crate::capability::ownership::OwnershipTree::new()),
    );
    let mut memory = crate::config::MemoryConfig::default();
    memory.embedding.providers.clear();
    memory.profile.enabled = false;
    memory.dreaming.enabled = false;
    runtime
        .configure_services(MemoryServicesConfig {
            app_config: Arc::new(tokio::sync::RwLock::new(crate::Config {
                memory,
                ..Default::default()
            })),
            raw_store: raw_store.clone(),
            session_store: None,
            provider: None,
            provider_secrets: None,
            extensions: Arc::new(crate::memory::extensions::MemoryExtensionRegistry::new()),
            state_db: None,
            default_agent_id: crate::routing::DEFAULT_AGENT_ID.into(),
            curated_root: raw_dir.path().join("curated"),
            snapshot_dir: raw_dir.path().join("snapshots"),
        })
        .unwrap();
    runtime.start().await.unwrap();
    let registry = BuiltinToolRegistry::with_config(BuiltinToolConfig {
        memory_runtime: Some(runtime.clone()),
        ..Default::default()
    })
    .await
    .unwrap();

    let ctx = TurnContext {
        session_key: SessionKey::main("researcher"),
        run_id: String::new(),
        channel_id: String::new(),
        conversation_id: String::new(),
        caller_role: None,
        channel_tool_permissions: None,
        unattended: false,
        plan_gate: None,
        side_question: false,
        telecom_authority: None,
    };
    let out = TURN_CONTEXT
        .scope(ctx, async {
            registry
                .execute_tool(
                    "flag_user_correction",
                    serde_json::json!({
                        "content": "Stop padding replies with restatements",
                        "severity": "med",
                    }),
                )
                .await
        })
        .await
        .expect("flag_user_correction dispatch");
    assert_eq!(out["success"], serde_json::json!(true), "{out}");

    let researcher = raw_store
        .get_raw_by_path_prefix_since("aleph://correction/", "researcher", 0, 10)
        .await
        .unwrap();
    assert_eq!(
        researcher.len(),
        1,
        "the correction must land in the corpus of the agent that ran the turn"
    );
    let base = raw_store
        .get_raw_by_path_prefix_since("aleph://correction/", "main", 0, 10)
        .await
        .unwrap();
    assert!(
        base.is_empty(),
        "nothing may land under the boot-time base agent"
    );
    runtime.stop().await.unwrap();
}

/// The tree-search pair reaches `execute_tool` and comes back with results.
///
/// Every other guard on these two asks a *registration* surface whether the
/// tool exists, and every registration surface answers yes even when the
/// dispatch arm is missing — that is precisely how `plugin_manage` shipped
/// answering `Unknown tool` while its 959 B description was billed on every
/// request. So this one runs the whole chain (catalog entry -> constructor ->
/// dispatch arm -> tool) against a real directory and asserts the *effect*:
/// a match found, an ignored tree not searched.
#[tokio::test]
async fn grep_and_find_dispatch_end_to_end_and_respect_gitignore() {
    use crate::executor::builtin_registry::{BuiltinToolConfig, BuiltinToolRegistry};
    use crate::executor::tool_registry::ToolRegistry;

    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(".gitignore"),
        "vendor/
",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("keep.rs"),
        "fn needle() {}
",
    )
    .unwrap();
    std::fs::create_dir(dir.path().join("vendor")).unwrap();
    std::fs::write(
        dir.path().join("vendor/dep.rs"),
        "fn needle() {}
",
    )
    .unwrap();

    let registry = BuiltinToolRegistry::with_config(BuiltinToolConfig::default())
        .await
        .unwrap();
    let root = dir.path().to_string_lossy().to_string();

    let grep = registry
        .execute_tool(
            "grep",
            serde_json::json!({ "pattern": "needle", "path": root }),
        )
        .await
        .expect("grep must dispatch, not answer `Unknown tool`");
    assert_eq!(grep["total_matches"], serde_json::json!(1), "{grep}");
    assert!(
        grep["matches"].as_str().unwrap().starts_with("keep.rs:1:"),
        "{grep}"
    );

    let find = registry
        .execute_tool(
            "find",
            serde_json::json!({ "pattern": "*.rs", "path": root }),
        )
        .await
        .expect("find must dispatch, not answer `Unknown tool`");
    assert_eq!(find["total"], serde_json::json!(1), "{find}");
    assert_eq!(find["paths"], serde_json::json!("keep.rs"), "{find}");
}

#[tokio::test]
async fn worktree_file_tools_follow_creation_actor_and_revocation() {
    use crate::executor::builtin_registry::{BuiltinToolConfig, BuiltinToolRegistry};
    use crate::executor::tool_registry::ToolRegistry;
    use crate::projects::{ProjectStore, Reservation};
    use aleph_protocol::worktrees::{OperationId, ProjectId};
    use serde_json::json;
    use std::fs;

    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let registry = BuiltinToolRegistry::with_config(BuiltinToolConfig::default())
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let tree = root.join("private");
    let file = tree.join("secret.txt");
    fs::create_dir(&tree).unwrap();
    fs::write(&file, "needle").unwrap();
    fs::write(root.join("public.txt"), "public").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&tree, root.join("alias")).unwrap();
    let read = || registry.execute_tool("file_read", json!({"path":file}));
    let list = || registry.execute_tool("file_ops", json!({"operation":"list", "path":root}));
    assert!(read().await.is_ok());

    let _guard = crate::projects::roster::TEST_GUARD
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let store = ProjectStore::shared();
    let project = store
        .create("file tools", Some("project-owner"), Some(&root))
        .unwrap();
    store.add_member(&project.id, "creator").unwrap();
    let reservation = store
        .reserve_worktree(&Reservation {
            project_id: ProjectId(project.id.clone()),
            creator_id: "creator".into(),
            operation_id: OperationId("registry-test".into()),
            title: "private".into(),
            description: None,
            repository: root.join(".git").display().to_string(),
            path: tree.display().to_string(),
            branch: "refs/heads/task/private".into(),
            base_ref: "HEAD".into(),
            base_commit: "a".repeat(40),
            merge_target: None,
        })
        .unwrap();
    assert!(read().await.is_err());
    for (actor, allowed) in [
        ("creator", true),
        ("project-owner", false),
        ("creator", true),
        ("creator", false),
    ] {
        if actor == "creator" && !allowed {
            store.remove_member(&project.id, actor).unwrap();
        }
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal(actor)),
            async {
                assert_eq!(read().await.is_ok(), allowed);
                let entries = list().await.unwrap();
                let names = entries["files"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|f| f["name"].as_str().unwrap())
                    .collect::<Vec<_>>();
                assert!(names.contains(&"public.txt"));
                assert_eq!(names.contains(&"private"), allowed);
                #[cfg(unix)]
                assert_eq!(names.contains(&"alias"), allowed);
                for (tool, pattern, field) in [
                    ("find", "secret.txt", "total"),
                    ("grep", "needle", "total_matches"),
                ] {
                    // A project scan never descends into managed trees, even for the creator.
                    for no_ignore in [false, true] {
                        let result = registry
                            .execute_tool(
                                tool,
                                json!({"path":root, "pattern":pattern, "no_ignore":no_ignore}),
                            )
                            .await
                            .unwrap();
                        assert_eq!(
                            result[field],
                            json!(0),
                            "{actor} {tool} no_ignore={no_ignore}: {result}"
                        );
                    }
                    let direct = registry
                        .execute_tool(tool, json!({"path":tree, "pattern":pattern}))
                        .await;
                    if allowed {
                        let result = direct.unwrap();
                        assert_eq!(result[field], json!(1), "{actor} {tool}: {result}");
                    } else {
                        assert!(direct.is_err(), "{actor} {tool}: {direct:?}");
                    }
                }
                if !allowed {
                    assert!(registry
                        .execute_tool("file_write", json!({"file_path":file,"content":"changed"}))
                        .await
                        .is_err());
                    assert!(registry
                        .execute_tool(
                            "file_edit",
                            json!({"file_path":file,"old_string":"needle","new_string":"changed"})
                        )
                        .await
                        .is_err());
                    let patch = format!(
                        "*** Begin Patch\n*** Add File: {}\n+changed\n*** End Patch\n",
                        tree.join("new").display()
                    );
                    let result = registry
                        .execute_tool("apply_patch", json!({"patch":patch}))
                        .await
                        .unwrap();
                    assert_eq!(result["success"], false);
                    assert!(!tree.join("new").exists());
                    assert_eq!(fs::read_to_string(&file).unwrap(), "needle");
                }
            },
        )
        .await;
    }
    store
        .update_worktree_state(
            reservation.snapshot(),
            aleph_protocol::worktrees::WorktreeState::Removed,
            None,
        )
        .unwrap();
}
