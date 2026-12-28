//! Tool category definitions for Panel UI display.
//!
//! Categories are display-only metadata — they don't affect tool filtering.
//! TOML config uses individual tool names/globs, not category IDs.

use serde::Serialize;

/// A logical group of tools for UI display
#[derive(Debug, Clone, Serialize)]
pub struct ToolCategory {
    /// Group identifier (e.g., "`search_web`")
    pub id: &'static str,
    /// Human-readable group name
    pub name: &'static str,
    /// Tool names belonging to this group
    pub tools: &'static [&'static str],
}

/// All tool categories (ordered for UI display)
pub static TOOL_CATEGORIES: &[ToolCategory] = &[
    ToolCategory {
        id: "search_web",
        name: "搜索与网络",
        tools: &["search", "web_fetch", "research_contribute"],
    },
    ToolCategory {
        id: "file_code",
        name: "文件与代码",
        tools: &[
            "file_ops",
            "grep",
            "find",
            "file_read",
            "file_write",
            "file_edit",
            "apply_patch",
            "worktree_manage",
            "bash",
            "shell_access",
            "code_exec",
            crate::capability::codemode::NAME,
            crate::capability::code_workers::START,
            crate::capability::code_workers::STATUS,
            crate::capability::code_workers::APPLY,
            "code_check",
            "pdf_generate",
        ],
    },
    ToolCategory {
        id: "memory_knowledge",
        name: "记忆与知识",
        tools: &[
            "memory_runtime_status",
            "memory_runtime_start",
            "memory_runtime_stop",
            "memory_search",
            "memory_browse",
            "memory_explore",
            "memory_timeline",
            "memory_reflect",
            "memory_trace",
            "recall_context",
            "recall_events",
            "governance_metrics",
            "ctx_search",
            "remember",
            "note_manage",
            "note_orient",
            "note_schema",
            "note_graph_query",
            "user_profile",
            "session_complete",
            "flag_user_correction",
            "session_search",
            "skill_list",
            "skill_read",
            "scratchpad",
        ],
    },
    ToolCategory {
        id: "content_gen",
        name: "内容生成",
        tools: &[
            "workspace_document",
            "image_generate",
            "video_generate",
            "audio_generate",
            "speech_generate",
            "media_send",
            "artifact_publish",
            // The whiteboard tool: its register is producing content the user
            // sees (images, html frames, slides), not managing infrastructure.
            "canvas",
        ],
    },
    ToolCategory {
        id: "system_config",
        name: "系统与配置",
        tools: &[
            "desktop",
            "desktop_ax_query_focused",
            "desktop_ax_query_tree",
            "desktop_ax_query_by_role",
            "desktop_ax_snapshot",
            "desktop_check_permissions",
            "desktop_gui_locate",
            "desktop_som",
            "self_manage",
            "hooks_manage",
            "plugin_manage",
            "context_plugin",
            "self_config",
            "read_config_guide",
            "config_audit",
            "doctor",
            // Sibling of `doctor`, not of the hub tools: a read-only sensor
            // over what is installed. Deliberately NOT in `extensions_store`,
            // whose membership means "can change what is installed" — the
            // `verify` agent denies that whole family, and denying a pure read
            // to an agent whose job is reading would be backwards.
            "tool_usage",
            // Runtime ledger's tool face (R8): `list` is a read, `install` is
            // not — but this table is display-only (see this file's module
            // doc), so its authorization lives in
            // `method_authz::OPERATOR_TOOLS`, not here.
            "runtime_manage",
            // The capability runtime's own diagnostic surface — a sibling of
            // `runtime_manage` and `doctor` (it inspects and controls the
            // runtime the registry built), enablement-gated on
            // `ALEPH_CAPABILITY_DIAGNOSTICS=1` and operator-only.
            "capability_projection_diagnostics",
            "select_model",
            "list_models",
            "vault_store",
            "channel_pairing",
            "google_meet",
            "voice_mode_set",
            "local_voice",
            "initiate_call",
            "answer_call",
            "hangup",
            "cancel_output",
            "call_status",
            "ask_user",
            "skill_status",
            "skill_install",
            "skill_manage",
            "system",
            "pim",
            "permission",
            "automation",
            "media",
            "goal",
            "loop",
            "loop_graph",
            "strategy",
        ],
    },
    ToolCategory {
        id: "browser",
        name: "浏览器",
        tools: &[
            "browser_open",
            "browser_companion",
            "browser_click",
            "browser_type",
            "browser_screenshot",
            "browser_snapshot",
            "browser_navigate",
            "browser_tabs",
            "browser_select",
            "browser_evaluate",
            "browser_fill_form",
            "browser_press_key",
            "browser_wait_for",
            "browser_exec",
            "browser_console",
            "browser_hover",
            "browser_scroll",
            "browser_pdf",
            "browser_record",
            "browser_qa",
            "browser_network",
            "browser_dialog",
            "browser_drag",
            "browser_upload",
            "browser_resize",
            "browser_emulate",
            "browser_cookies",
            "browser_session",
            "browser_profile",
        ],
    },
    ToolCategory {
        id: "media",
        name: "媒体理解",
        tools: &["media_understand", "audio_transcribe", "document_extract"],
    },
    // -- Multi-agent collaboration modes --
    ToolCategory {
        id: "delegate",
        name: "Agent 间通信",
        tools: &[
            "session_send",
            "session_list",
            "gateway_route",
            "channel_message",
            "channel_directory",
            "channel_outbox",
        ],
    },
    ToolCategory {
        id: "team",
        name: "团队协调",
        tools: &[
            "team_create",
            "team_from_template",
            "team_snapshot",
            "team_usage",
            "team_workflow_canvas",
            "team_delegate",
            "team_status",
            "team_disband",
            "team_set_protocol",
            "team_member_add",
            "team_member_remove",
            "team_digest",
            "message_send",
            "inbox_read",
            "plan_submit",
            "plan_resolve",
            "lifecycle_idle",
            "lifecycle_request_shutdown",
            "lifecycle_resolve_shutdown",
            "task_create",
            "task_update",
            "task_list",
            "task_wait",
            "task_comment",
            "team_acp_member",
            "workflow_step_review",
            "swarm",
            "workflow",
            "team_task_control",
            "task_exit_journal",
            "task_submit",
            "task_review",
            "task_read_artifact",
            "session_collaborate",
            "session_turn",
            "session_read",
            // A project room is the HUMAN-side collaboration container: a
            // roster of people, a shared session, its own memory partition.
            // It sits with team coordination rather than agent management
            // because its members are principals, not personas.
            "project_manage",
        ],
    },
    // -- Infrastructure --
    ToolCategory {
        id: "agent_mgmt",
        name: "Agent 管理",
        tools: &[
            "agent_create",
            "agent_list",
            "agent_switch",
            "agent_unbind",
            "agent_delete",
            "agent_update",
            "agent_info",
            "agent_identity",
            // Agent ↔ AgentEnv is 1:1, so a workspace record IS an agent's
            // environment — it belongs with the agent family, not in a
            // category of its own.
            "workspace_manage",
        ],
    },
    ToolCategory {
        id: "session_mgmt",
        name: "会话管理",
        tools: &[
            "session_new",
            "session_compact",
            "session_decompress",
            "context_status",
            "session_rename",
            "session_set_mode",
        ],
    },
    ToolCategory {
        id: "automation",
        name: "自动化",
        tools: &["cron_manage", "pr_delegation"],
    },
    ToolCategory {
        id: "extensions_store",
        name: "扩展商店",
        tools: &[
            "hub_catalog_search",
            "hub_catalog_sync",
            "hub_resolve_spec",
            "hub_fetch_docs",
            "hub_install_run",
            "hub_install_verify",
        ],
    },
    ToolCategory {
        id: "acp",
        name: "外部代码 Agent",
        tools: &["acp_delegate", "acp_switch", "acp_session_control"],
    },
    ToolCategory {
        id: "a2a",
        name: "远程 A2A Agent",
        tools: &["a2a_delegate", "a2a_agents"],
    },
    ToolCategory {
        id: "heartbeat",
        name: "心跳监控",
        tools: &[
            "heartbeat_list",
            "heartbeat_create",
            "heartbeat_update",
            "heartbeat_delete",
            "heartbeat_toggle",
            "heartbeat_report",
        ],
    },
    ToolCategory {
        id: "cluster",
        name: "集群节点",
        tools: &[
            "node_list",
            "node_invoke",
            "node_invoke_many",
            "node_file",
            "node_manage",
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::builtin_registry::BUILTIN_TOOL_DEFINITIONS;

    #[test]
    fn test_all_builtin_tools_have_a_group() {
        let grouped: std::collections::HashSet<&str> = TOOL_CATEGORIES
            .iter()
            .flat_map(|g| g.tools.iter().copied())
            .collect();

        for def in BUILTIN_TOOL_DEFINITIONS.iter() {
            assert!(
                grouped.contains(def.name),
                "Builtin tool '{}' is not in any group",
                def.name
            );
        }
    }

    /// The reverse direction of `test_all_builtin_tools_have_a_group`, scoped to
    /// the one group other code derives an invariant from: `agents::registry`
    /// reads `extensions_store` to prove the read-only verifier denies every Hub
    /// tool, so a typo'd or stale name here would make that check assert about
    /// nothing.
    ///
    /// Deliberately **not** applied to every group: builtins reach the registry by
    /// two paths — `BUILTIN_TOOL_DEFINITIONS` (config-gated tools) and
    /// `builder/core_tools.rs` (always-on core tools, registered by inline
    /// `reg("name", …)` calls with no list to join against). `scratchpad` is a
    /// live tool that legitimately appears in a group and not in the definitions
    /// table. Widening this assertion means first giving the core path a data
    /// source; until then it would fail on working tools.
    #[test]
    fn extensions_store_group_names_only_defined_tools() {
        let defined: Vec<&str> = BUILTIN_TOOL_DEFINITIONS.iter().map(|d| d.name).collect();
        let family = TOOL_CATEGORIES
            .iter()
            .find(|c| c.id == "extensions_store")
            .expect("extensions_store tool category");
        for tool in family.tools {
            assert!(
                defined.contains(tool),
                "extensions_store lists '{tool}', which is not in BUILTIN_TOOL_DEFINITIONS"
            );
        }
    }

    #[test]
    fn test_no_duplicate_tools_across_groups() {
        let mut seen = std::collections::HashSet::new();
        for group in TOOL_CATEGORIES {
            for tool in group.tools {
                assert!(
                    seen.insert(tool),
                    "Tool '{}' appears in multiple groups",
                    tool
                );
            }
        }
    }

    /// Reverse of the catalog-only check, but across BOTH the
    /// `BUILTIN_TOOL_DEFINITIONS` table AND `REGISTRY_ONLY_DESCRIPTIONS`
    /// (the catalog is no longer the whole of what the model sees; ten
    /// tools reach it via `builder/core_tools.rs` alone and must still
    /// appear in a group, or the Panel never surfaces them).
    ///
    /// Named per-tool, not per-missing-line, so a future orphan is
    /// easy to triage.
    ///
    /// `INJECTED_TOOL_DESCRIPTIONS`, the third measured surface, is
    /// deliberately NOT joined here — and this omission is not the same kind
    /// of oversight the paragraph above describes. Groups answer "what may a
    /// user assign to an agent"; `subagent` is exempt from the allow-filter by
    /// construction (`ScopedToolService::is_allowed`) precisely because it is
    /// not registry-backed and not user-selectable, so demanding a group for it
    /// would put a row in the Panel's picker for a tool that picker cannot
    /// govern. Measurement and discoverability are two questions; they do not
    /// share a predicate just because they can share a table.
    #[test]
    fn every_accounted_tool_appears_in_some_group() {
        let grouped: std::collections::HashSet<&str> = TOOL_CATEGORIES
            .iter()
            .flat_map(|g| g.tools.iter().copied())
            .collect();
        let mut orphans = Vec::new();
        for def in BUILTIN_TOOL_DEFINITIONS.iter() {
            if !grouped.contains(def.name) {
                orphans.push(def.name.to_string());
            }
        }
        for (name, _) in super::super::REGISTRY_ONLY_DESCRIPTIONS.iter().copied() {
            // REGISTRY_ONLY_DESCRIPTIONS is not test-gated any more: it is
            // the runtime source of truth for the descriptions of the tools
            // the registry registers outside the catalog, and the Panel's
            // tool schema reads it. Reached via the re-export at
            // `builtin_registry/mod.rs`.
            if !grouped.contains(name) {
                orphans.push(name.to_string());
            }
        }
        assert!(
            orphans.is_empty(),
            "these tools reach the model but are listed in no group: {orphans:?}"
        );
    }

    /// The other direction of the Hub drift guard.
    ///
    /// `agents::registry`'s `verify_denies_every_hub_tool` derives the family
    /// from the GROUP; this one derives it from the CATALOG, which is where a
    /// new `hub_*` tool lands first. `verify`'s `denied_tools` is an
    /// exact-match list, so a Hub tool that reaches the catalog without
    /// reaching that list stays reachable through `verify`'s `*` allow — the
    /// read-only verifier could then install extensions.
    ///
    /// The deny list itself is not touched here: this guard only says that a
    /// catalog tool of the Hub family must be denied by `verify`.
    #[test]
    fn verify_denies_every_hub_tool_in_the_catalog() {
        let agents = crate::agents::builtin_agents();
        let verify = agents
            .iter()
            .find(|agent| agent.id == "verify")
            .expect("verify builtin must exist");
        let family: Vec<&str> = BUILTIN_TOOL_DEFINITIONS
            .iter()
            .map(|def| def.name)
            .filter(|name| name.starts_with("hub_"))
            .collect();
        assert!(
            !family.is_empty(),
            "the catalog must still contain the Hub family"
        );
        for name in family {
            assert!(
                !verify.is_tool_allowed(name),
                "verify must deny every Hub tool; '{name}' is in the catalog but not in verify's \
                 denied_tools"
            );
        }
    }
}
