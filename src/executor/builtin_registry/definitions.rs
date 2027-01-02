//! Builtin tool definitions — static catalog base.
//!
//! # Architecture
//!
//! `BUILTIN_TOOL_DEFINITIONS` is the static, unconditional subset of the
//! builtin tool surface: the names/descriptions that exist regardless of
//! runtime configuration. It seeds the slash-command catalog and the base of
//! the LLM tool list.
//!
//! It is not the construction path. The runtime builds its tools through
//! `BuiltinToolRegistry::with_config()` → `builder/constructor/mod.rs`.
//! `create_tool_boxed()` is a name→tool table kept for ad-hoc, direct
//! construction; it currently has no production caller, so it does not have
//! to be kept in step with the constructor.
//!
//! It is deliberately NOT the complete tool surface. Conditionally-registered
//! tools (generation tools gated on a provider, team tools gated on a coord
//! store, ACP tools, meta discovery tools, LLM-only tools like
//! `scratchpad`/`goal`) live only in `BuiltinToolRegistry`'s runtime metadata
//! map, populated by the builder. The LLM tool list is therefore completed
//! from `BuiltinToolRegistry::unified_tools()` at agent init — adding a tool
//! here is only needed when it should also have a command surface and be
//! advertised even before its dependencies are configured.
//!
//! # Invariant: `description` is never a literal here
//!
//! Every entry's `description` must reference the named tool's own
//! `DESCRIPTION` const. Writing the text inline instead does not "duplicate"
//! it — it **replaces** it: `agent_init` builds the model's tool list from this
//! catalog and then appends only names the catalog did not already claim
//! (`filter(|t| !existing.contains(&t.name))`), so a literal here silently
//! shadows both the tool's `AlephTool::DESCRIPTION` and whatever the registry
//! constructor registers under that name. The failure is invisible from every
//! direction: the tool compiles, its const has tests, the catalog has tests,
//! and the model simply never receives a word of it.
//!
//! That was not hypothetical. Until 2026-08-04, 143 of 155 entries were
//! literals; `no_sentence_is_stated_twice` recorded that the memory writers'
//! `AFTER A SUCCESSFUL WRITE` contract "ships zero times" for exactly this
//! reason, and the 2026-07-26 prompt-prune round moved ~750 tokens out of a
//! prompt layer and into tool descriptions that were not connected — deleting
//! the text while believing it had been relocated.
//!
//! Guarded by `no_catalog_entry_inlines_its_description`. A tool with no
//! `DESCRIPTION` const gets one (see `NoteOrientTool`), rather than an entry
//! here growing a literal.
//!
//! # Usage
//!
//! - `BUILTIN_TOOL_DEFINITIONS` - List of all tool definitions
//! - `create_tool_boxed()` - Create a boxed tool instance by name (no
//!   production caller; the runtime path is `BuiltinToolRegistry::with_config()`)

use crate::sync_primitives::Arc;

use crate::builtin_tools::note_manage::NoteManageTool;
use crate::builtin_tools::skill_reader::ListSkillsTool as SkillListTool;
use crate::builtin_tools::{
    ApplyPatchTool, BashExecTool, CodeCheckTool, CodeExecTool, ConfigAuditTool, CtxSearchTool,
    DesktopAxQueryByRole, DesktopAxQueryFocused, DesktopAxQueryTree, DesktopAxSnapshot,
    DesktopCheckPermissions, DesktopGuiLocate, DesktopSom, DesktopTool, DoctorTool, FileEditTool,
    FileOpsTool, FileReadTool, FileWriteTool, FindTool, FlagUserCorrectionTool, GrepTool,
    ImageGenerateTool, PdfGenerateTool, ReadConfigGuideTool, RecallEventsTool, RememberTool,
    SearchTool, SelectModelTool, SelfManageTool, VaultStoreTool, WebFetchTool,
};
use crate::tools::AlephToolDyn;

use super::BuiltinToolConfig;

/// Definition of a builtin tool
///
/// This struct describes how to create and identify a builtin tool.
#[derive(Clone)]
pub struct BuiltinToolDefinition {
    /// Tool name (e.g., "search", "bash", "`file_ops`")
    pub name: &'static str,
    /// Tool description for AI prompts
    pub description: &'static str,
}

/// All builtin tools in the system - Single Source of Truth
///
/// This is the authoritative list of all builtin tools.
/// Both `BuiltinToolRegistry` and `AlephToolServer` use this list.
pub const BUILTIN_TOOL_DEFINITIONS: &[BuiltinToolDefinition] = &[
    BuiltinToolDefinition {
        name: "workspace_document",
        description: <crate::builtin_tools::workbench::WorkbenchTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "research_contribute",
        description: <crate::builtin_tools::research::ResearchTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "search",
        description: <crate::builtin_tools::search::SearchTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "web_fetch",
        description: <crate::builtin_tools::web_fetch::WebFetchTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "file_ops",
        description: <FileOpsTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "grep",
        description: <GrepTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "find",
        description: <FindTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "file_read",
        description: <FileReadTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "file_write",
        description: <FileWriteTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "file_edit",
        description: <FileEditTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "apply_patch",
        description: <ApplyPatchTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "bash",
        description: <crate::builtin_tools::bash_exec::BashExecTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "code_exec",
        description: <crate::builtin_tools::code_exec::CodeExecTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: crate::capability::codemode::NAME,
        description: <crate::capability::codemode::CodeModeTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: crate::capability::code_workers::START,
        description: <crate::capability::code_workers::CodeWorkerStart as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: crate::capability::code_workers::STATUS,
        description: <crate::capability::code_workers::CodeWorkerStatus as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: crate::capability::code_workers::APPLY,
        description: <crate::capability::code_workers::CodeWorkerApply as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "code_check",
        description: <crate::builtin_tools::code_check::CodeCheckTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "context_status",
        description: <crate::builtin_tools::ContextStatusTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "ctx_search",
        description: <crate::builtin_tools::ctx_search::CtxSearchTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "recall_events",
        description: <crate::builtin_tools::recall_events::RecallEventsTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        // Store access is resolved from the authenticated host turn at dispatch.
        name: "session_decompress",
        description: <crate::builtin_tools::SessionDecompressTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "pdf_generate",
        description: <crate::builtin_tools::pdf_generate::PdfGenerateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "image_generate",
        description: <crate::builtin_tools::ImageGenerateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "skill_list",
        description: <crate::builtin_tools::ListSkillsTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "skill_read",
        description: <crate::builtin_tools::ReadSkillTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "gateway_route",
        description: <crate::builtin_tools::gateway_route::GatewayRouteTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "desktop",
        description: <crate::builtin_tools::desktop::DesktopTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "desktop_ax_query_focused",
        description: <crate::builtin_tools::DesktopAxQueryFocused as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "desktop_ax_query_tree",
        description: <crate::builtin_tools::DesktopAxQueryTree as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "desktop_ax_query_by_role",
        description: <crate::builtin_tools::DesktopAxQueryByRole as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "desktop_ax_snapshot",
        description: <crate::builtin_tools::DesktopAxSnapshot as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "desktop_som",
        description: <crate::builtin_tools::DesktopSom as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "desktop_gui_locate",
        description: <crate::builtin_tools::DesktopGuiLocate as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "desktop_check_permissions",
        description: <crate::builtin_tools::DesktopCheckPermissions as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "read_config_guide",
        description: <crate::builtin_tools::config_guide::ReadConfigGuideTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "config_audit",
        description: <crate::builtin_tools::config_audit::ConfigAuditTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "doctor",
        description: <crate::builtin_tools::doctor::DoctorTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "select_model",
        description: <crate::builtin_tools::select_model::SelectModelTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "list_models",
        description: <crate::builtin_tools::list_models::ListModelsTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Reads the ledger + config from process-global paths, like `doctor`.
    BuiltinToolDefinition {
        name: "runtime_manage",
        description: <crate::builtin_tools::runtime_manage::RuntimeManageTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "self_manage",
        description: <crate::builtin_tools::self_manage::SelfManageTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "hooks_manage",
        description: <crate::builtin_tools::hooks_manage::HooksManageTool as crate::tools::AlephTool>::DESCRIPTION,
        // Reads the process-global extension manager, not injected config.
    },
    BuiltinToolDefinition {
        name: "plugin_manage",
        description: <crate::builtin_tools::plugin_manage::PluginManageTool as crate::tools::AlephTool>::DESCRIPTION,
        // Same process-global extension manager as `hooks_manage`.
    },
    BuiltinToolDefinition {
        name: "context_plugin",
        description: <crate::builtin_tools::context_plugin::ContextPluginTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "worktree_manage",
        description: crate::capability::worktrees::DESCRIPTION,
    },
    // The model's face of project rooms (R8 twin of `projects.*`). Shares the
    // one process-global `ProjectStore` and the same `authz` predicates the
    // RPC handlers use, so a room renamed in words and one renamed by a click
    // are the same write and the same event.
    BuiltinToolDefinition {
        name: "project_manage",
        description: <crate::builtin_tools::project_manage::ProjectManageTool as crate::tools::AlephTool>::DESCRIPTION,
        // Reads the process-global project catalogue, not injected config.
        // The security store and event bus are injected cells, and both are
        // optional — their absence narrows what the tool can do, never widens.
    },
    BuiltinToolDefinition {
        name: "self_config",
        description: <crate::builtin_tools::self_config::SelfConfigTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "vault_store",
        description: <crate::builtin_tools::vault_store::VaultStoreTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "memory_search",
        description: <crate::builtin_tools::memory_search::MemorySearchTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "memory_browse",
        description: <crate::builtin_tools::memory_browse::MemoryBrowseTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "memory_explore",
        description: <crate::builtin_tools::memory_explore::MemoryExploreTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "memory_timeline",
        description: <crate::builtin_tools::memory_timeline::MemoryTimelineTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "remember",
        // Point at the const, do not restate it. A literal here SHADOWS the
        // tool's own `DESCRIPTION`: `agent_init` builds the LLM tool list from
        // this catalog and then only APPENDS registry tools whose name is not
        // already present, so whatever is written here is the only thing the
        // model ever reads. The D4 acknowledgment contract, the batch/budget
        // semantics and the `memory_trace` pointer all live in the const and
        // shipped nowhere while this line was prose.
        description: <RememberTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "node_list",
        description: <crate::builtin_tools::node_list::NodeListTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "node_invoke",
        description: <crate::builtin_tools::node_invoke::NodeInvokeTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "node_invoke_many",
        description: <crate::builtin_tools::node_invoke_many::NodeInvokeManyTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "node_manage",
        description: <crate::builtin_tools::node_manage::NodeManageTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "agent_identity",
        // Points at the const, and must keep doing so. A literal here SHADOWS
        // `AgentIdentityTool::DESCRIPTION` outright — `agent_init` only appends
        // registry tools whose name the catalog does not already carry — and the
        // literal that used to sit here did not so much as mention `export`,
        // so the whole pin-the-root-fingerprint contract shipped to nobody.
        // Pinned by `agent_identity::tests::the_catalog_ships_the_tools_own_description`.
        description: <crate::builtin_tools::agent_identity::AgentIdentityTool
            as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "node_file",
        description: <crate::builtin_tools::node_file::NodeFileTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Memory lifecycle & knowledge-wiki tools — require a memory backend / wiki /
    // profile synthesizer; created dynamically in BuiltinToolRegistry::with_config().
    BuiltinToolDefinition {
        name: "memory_runtime_status",
        description: <crate::builtin_tools::runtime_control::MemoryRuntimeStatusTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "memory_runtime_start",
        description: <crate::builtin_tools::runtime_control::MemoryRuntimeStartTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "memory_runtime_stop",
        description: <crate::builtin_tools::runtime_control::MemoryRuntimeStopTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "memory_reflect",
        description: <crate::builtin_tools::memory_reflect::MemoryReflectTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "recall_context",
        description: crate::builtin_tools::recall_context::RecallContextTool::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "memory_trace",
        // The const, not a hand-copied duplicate of it — same reason as the
        // file tools above: this is the model-facing list, so a literal here
        // silently drifts from the guidance the tool documents about itself.
        description: crate::builtin_tools::memory_trace::MemoryTraceTool::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "note_graph_query",
        description: crate::builtin_tools::note_graph_query::NoteGraphQueryTool::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "governance_metrics",
        // Points at the const, not a paraphrase of it: a literal here SHADOWS
        // `GovernanceMetricsTool::DESCRIPTION` (agent_init only appends
        // registry tools whose name this catalog does not already carry), and
        // the sentence being shadowed is the one that decides whether an audit
        // verdict is right — "synthesis_sum is 0 on every consolidate run by
        // design". The audit template was carrying a second copy of it purely
        // because this destination was dark.
        description: <crate::builtin_tools::governance_metrics::GovernanceMetricsTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "tool_usage",
        // Const, not a literal: a literal here would SHADOW
        // `ToolUsageTool::DESCRIPTION` (agent_init only appends registry tools
        // whose name this catalog does not already carry), and the sentence
        // being shadowed is the one that stops the model reading a `—` count as
        // "unused" and proposing to delete a hooks-only plugin.
        description: <crate::builtin_tools::tool_usage::ToolUsageTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "note_orient",
        description: crate::builtin_tools::note_orient::NoteOrientTool::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "note_schema",
        description: crate::builtin_tools::note_schema::NoteSchemaTool::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "user_profile",
        description: crate::builtin_tools::user_profile::UserProfileTool::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "session_complete",
        description: <crate::builtin_tools::session_complete::SessionCompleteTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "flag_user_correction",
        // See the `remember` entry: a literal here shadows the const, and this
        // tool's D4 acknowledgment contract lives only in the const.
        description: <FlagUserCorrectionTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "initiate_call",
        description: <crate::builtin_tools::call_lifecycle::InitiateCallTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "answer_call",
        description: <crate::builtin_tools::call_lifecycle::AnswerCallTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "hangup",
        description: <crate::builtin_tools::call_lifecycle::HangupTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "cancel_output",
        description: <crate::builtin_tools::call_lifecycle::CancelOutputTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "call_status",
        description: <crate::builtin_tools::call_lifecycle::CallStatusTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "session_list",
        description: <crate::builtin_tools::sessions::list_tool::SessionsListTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "session_send",
        description: <crate::builtin_tools::sessions::send_tool::SessionsSendTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "session_new",
        description: <crate::builtin_tools::sessions::new_tool::SessionNewTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "session_compact",
        description: <crate::builtin_tools::sessions::compact_tool::SessionCompactTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "session_rename",
        description: <crate::builtin_tools::sessions::set_topic_tool::SessionSetTopicTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "session_set_mode",
        description: <crate::builtin_tools::sessions::set_mode_tool::SessionSetModeTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "session_search",
        description: <crate::builtin_tools::session_search::SessionSearchTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "cron_manage",
        description: <crate::builtin_tools::cron_manage::CronManageTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Heartbeat management tools — require SharedHeartbeatService
    BuiltinToolDefinition {
        name: "heartbeat_list",
        description: <crate::builtin_tools::heartbeat_manage::HeartbeatListTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "heartbeat_create",
        description: <crate::builtin_tools::heartbeat_manage::HeartbeatCreateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "heartbeat_update",
        description: <crate::builtin_tools::heartbeat_manage::HeartbeatUpdateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "heartbeat_delete",
        description: <crate::builtin_tools::heartbeat_manage::HeartbeatDeleteTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "heartbeat_toggle",
        description: <crate::builtin_tools::heartbeat_manage::HeartbeatToggleTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Heartbeat report tool — always available, used during L2 heartbeat execution
    BuiltinToolDefinition {
        name: "heartbeat_report",
        description: <crate::builtin_tools::heartbeat_manage::HeartbeatReportTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "agent_create",
        description: <crate::builtin_tools::agent_manage::create::AgentCreateTool as crate::tools::AlephTool>::DESCRIPTION,
    },

    BuiltinToolDefinition {
        name: "agent_list",
        description: <crate::builtin_tools::agent_manage::list::AgentListTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "agent_delete",
        description: <crate::builtin_tools::agent_manage::delete::AgentDeleteTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "agent_switch",
        description: <crate::builtin_tools::agent_manage::switch::AgentSwitchTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "agent_unbind",
        description: <crate::builtin_tools::agent_manage::unbind::AgentUnbindTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "agent_update",
        description: <crate::builtin_tools::agent_manage::update::AgentUpdateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "agent_info",
        description: <crate::builtin_tools::agent_manage::info::AgentInfoTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // The conversational face of `workspace.*` (R8). Shares every verdict with
    // the RPC handlers via `gateway::agent_env::ops`.
    BuiltinToolDefinition {
        name: "workspace_manage",
        description: <crate::builtin_tools::workspace_manage::WorkspaceManageTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // The model's face of the whiteboard (R8 twin of `canvas.*`). Shares the
    // one `CanvasStore` instance with the RPC handlers.
    BuiltinToolDefinition {
        name: "canvas",
        description: <crate::builtin_tools::canvas::CanvasTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Browser tools — always available, share a ProfileManager
    BuiltinToolDefinition {
        name: "browser_open",
        description: <crate::builtin_tools::browser_tools::open::BrowserOpenTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_companion",
        description: <crate::builtin_tools::browser_tools::companion::BrowserCompanionTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_click",
        description: <crate::builtin_tools::browser_tools::click::BrowserClickTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_type",
        description: <crate::builtin_tools::browser_tools::type_text::BrowserTypeTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_screenshot",
        description: <crate::builtin_tools::browser_tools::screenshot::BrowserScreenshotTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_snapshot",
        description: <crate::builtin_tools::browser_tools::snapshot::BrowserSnapshotTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_navigate",
        description: <crate::builtin_tools::browser_tools::navigate::BrowserNavigateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_tabs",
        description: <crate::builtin_tools::browser_tools::tabs::BrowserTabsTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_select",
        description: <crate::builtin_tools::browser_tools::select::BrowserSelectTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_evaluate",
        description: <crate::builtin_tools::browser_tools::evaluate::BrowserEvaluateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_fill_form",
        description: <crate::builtin_tools::browser_tools::fill_form::BrowserFillFormTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_press_key",
        description: <crate::builtin_tools::browser_tools::press_key::BrowserPressKeyTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_wait_for",
        description: <crate::builtin_tools::browser_tools::wait_for::BrowserWaitForTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_exec",
        description: <crate::builtin_tools::browser_tools::exec::BrowserExecTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_console",
        description: <crate::builtin_tools::browser_tools::console::BrowserConsoleTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_hover",
        description: <crate::builtin_tools::browser_tools::hover::BrowserHoverTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_scroll",
        description: <crate::builtin_tools::browser_tools::scroll::BrowserScrollTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_pdf",
        description: <crate::builtin_tools::browser_tools::pdf::BrowserPdfTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_record",
        description: <crate::builtin_tools::browser_tools::record::BrowserRecordTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_qa",
        description: <crate::builtin_tools::browser_tools::qa::BrowserQaTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_network",
        description: <crate::builtin_tools::browser_tools::network::BrowserNetworkTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_dialog",
        description: <crate::builtin_tools::browser_tools::dialog::BrowserDialogTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_drag",
        description: <crate::builtin_tools::browser_tools::drag::BrowserDragTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_upload",
        description: <crate::builtin_tools::browser_tools::upload::BrowserUploadTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_resize",
        description: <crate::builtin_tools::browser_tools::resize::BrowserResizeTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_emulate",
        description: <crate::builtin_tools::browser_tools::emulate::BrowserEmulateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_cookies",
        description: <crate::builtin_tools::browser_tools::cookies::BrowserCookiesTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_session",
        description: <crate::builtin_tools::browser_tools::session::BrowserSessionTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "browser_profile",
        description: <crate::builtin_tools::browser_tools::profile_tool::BrowserProfileTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Media tools — require MediaPipeline
    BuiltinToolDefinition {
        name: "media_understand",
        description: <crate::builtin_tools::media_tools::understand::MediaUnderstandTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "audio_transcribe",
        description: <crate::builtin_tools::media_tools::transcribe::AudioTranscribeTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "document_extract",
        description: <crate::builtin_tools::media_tools::extract::DocumentExtractTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Aleph Hub tools — require CatalogCache
    BuiltinToolDefinition {
        name: "hub_catalog_search",
        description: <crate::builtin_tools::hub::catalog_search::HubCatalogSearchTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "hub_catalog_sync",
        description: <crate::builtin_tools::hub::catalog_sync::HubCatalogSyncTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "hub_resolve_spec",
        description: <crate::builtin_tools::hub::resolve_spec::HubResolveSpecTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "hub_install_run",
        description: <crate::builtin_tools::hub::install_run::HubInstallRunTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "hub_install_verify",
        description: <crate::builtin_tools::hub::install_verify::HubInstallVerifyTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "hub_fetch_docs",
        description: <crate::builtin_tools::hub::fetch_docs::HubFetchDocsTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Team management tools — require TeamStore
    BuiltinToolDefinition {
        name: "team_create",
        description: <crate::builtin_tools::TeamCreateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "team_delegate",
        description: <crate::builtin_tools::TeamDelegateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "team_status",
        description: <crate::builtin_tools::TeamStatusTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "team_disband",
        description: <crate::builtin_tools::TeamDisbandTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "team_set_protocol",
        description: <crate::builtin_tools::TeamSetProtocolTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "team_member_add",
        description: <crate::builtin_tools::TeamMemberAddTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "team_member_remove",
        description: <crate::builtin_tools::TeamMemberRemoveTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "team_digest",
        description: <crate::builtin_tools::TeamDigestTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "team_from_template",
        description: <crate::builtin_tools::team::from_template::TeamFromTemplateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "team_snapshot",
        description: <crate::builtin_tools::team::snapshot::TeamSnapshotTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "team_usage",
        description: <crate::builtin_tools::team::usage::TeamUsageTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "team_workflow_canvas",
        description: <crate::builtin_tools::team::workflow_canvas::TeamWorkflowCanvasTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Team messaging tools — require MessageRouter / Inbox
    BuiltinToolDefinition {
        name: "message_send",
        description: <crate::builtin_tools::team::message_send::MessageSendTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "plan_submit",
        description: <crate::builtin_tools::team::plan_submit::PlanSubmitTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "plan_resolve",
        description: <crate::builtin_tools::team::plan_resolve::PlanResolveTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "inbox_read",
        description: <crate::builtin_tools::team::inbox_read::InboxReadTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Worker lifecycle tools — require MessageRouter + TeamStore
    BuiltinToolDefinition {
        name: "lifecycle_idle",
        description: <crate::builtin_tools::team::lifecycle_idle::LifecycleIdleTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "lifecycle_request_shutdown",
        description: <crate::builtin_tools::team::lifecycle_request_shutdown::LifecycleRequestShutdownTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "lifecycle_resolve_shutdown",
        description: <crate::builtin_tools::team::lifecycle_resolve_shutdown::LifecycleResolveShutdownTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Task coordination tools — require CoordTaskStore
    BuiltinToolDefinition {
        name: "task_create",
        description: <crate::builtin_tools::task_manage::create::TaskCreateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "task_update",
        description: <crate::builtin_tools::task_manage::update::TaskUpdateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "task_list",
        description: <crate::builtin_tools::task_manage::list::TaskListTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "task_wait",
        description: <crate::builtin_tools::task_manage::wait::TaskWaitTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "task_comment",
        description: <crate::builtin_tools::team::task_comment::TaskCommentTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "team_acp_member",
        description: <crate::builtin_tools::team::acp_member::TeamAcpMemberTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "workflow_step_review",
        description: <crate::builtin_tools::team::workflow_step::WorkflowStepReviewTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "swarm",
        description: crate::builtin_tools::swarm::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "workflow",
        // Point at the constant, do not restate it. A hand-written literal here
        // SHADOWS the tool's own `DESCRIPTION` (agent_init builds the model's
        // tool table from this catalog first and then only appends names the
        // catalog lacks), and this one enumerated five of the fifteen actions —
        // so cancel / pause / resume / status / export / import / the proposal
        // family were never advertised to the model at all.
        description: <crate::builtin_tools::workflow_tool::WorkflowTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Task artifact tools — require ArtifactStore
    BuiltinToolDefinition {
        name: "task_submit",
        description: <crate::builtin_tools::team::task_submit::TaskSubmitTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "task_read_artifact",
        description: <crate::builtin_tools::team::task_read_artifact::TaskReadArtifactTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "task_review",
        description: <crate::builtin_tools::team::task_review::TaskReviewTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Collaborative session tools — require SessionCoordinator / SessionStore
    BuiltinToolDefinition {
        name: "session_collaborate",
        description: <crate::builtin_tools::team::session_collaborate::SessionCollaborateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "session_turn",
        description: <crate::builtin_tools::team::session_turn::SessionTurnTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "session_read",
        description: <crate::builtin_tools::team::session_read::SessionReadTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Channel management tools — require ChannelRegistry
    BuiltinToolDefinition {
        name: "channel_pairing",
        description: <crate::builtin_tools::channel_manage::ChannelPairingTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Google Meet — thin contract over an out-of-core transport bridge.
    // Always available; reports "bridge not configured" when no bridge is set.
    BuiltinToolDefinition {
        name: "google_meet",
        description: <crate::builtin_tools::google_meet::GoogleMeetTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Media send tool — no dependencies, just passes URLs through to ReplyEmitter
    BuiltinToolDefinition {
        name: "media_send",
        description: <crate::builtin_tools::media_send::MediaSendTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Deliverable publisher — needs only the artifact store, which resolves
    // from the data directory at first use.
    BuiltinToolDefinition {
        name: "artifact_publish",
        description: <crate::builtin_tools::artifact_publish::ArtifactPublishTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // Human-in-the-loop clarification tool — requires ChannelRegistry +
    // ClarificationManager (deferred injection).
    BuiltinToolDefinition {
        name: "ask_user",
        description: <crate::builtin_tools::ask_user::AskUserTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // voice_mode_set is a LLM tool only — NOT a slash command.
    // Use /voice on|off instead. Excluded from BUILTIN_TOOL_DEFINITIONS
    // to avoid appearing in command lists. Because the loop tool list is
    // sourced from BUILTIN_TOOL_DEFINITIONS, the agent-init builder appends
    // it (and `scratchpad`) to the LLM tool list from the registry map so it
    // stays callable — see agent_init/mod.rs "LLM-only builtin tools".

    // Skill management tools — LLM-callable tools for querying and configuring skills
    BuiltinToolDefinition {
        name: "skill_status",
        description: <crate::builtin_tools::skill_status::SkillStatusTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "skill_install",
        description: <crate::builtin_tools::skill_install::SkillInstallTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "skill_manage",
        description: <crate::builtin_tools::skill_manage::SkillManageTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "note_manage",
        // See the `remember` entry: a literal here shadows the const, and this
        // tool's D4 acknowledgment contract and `destination` receipt pointer
        // live only in the const.
        description: <NoteManageTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // ACP delegate tool — unified delegation to any external CLI agent.
    // Requires AcpAdapterManager; execution returns clear error if harness unavailable.
    BuiltinToolDefinition {
        name: "acp_delegate",
        description: <crate::builtin_tools::acp_tools::AcpDelegateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "acp_switch",
        description: <crate::builtin_tools::acp_tools::AcpSwitchTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    // A2A outbound tools — delegate to / manage remote Agent-to-Agent agents.
    // Require the A2A subsystem ([a2a] enabled); execution returns a clear error otherwise.
    BuiltinToolDefinition {
        name: "a2a_delegate",
        description: <crate::builtin_tools::a2a_tools::A2ADelegateTool as crate::tools::AlephTool>::DESCRIPTION,
    },
    BuiltinToolDefinition {
        name: "a2a_agents",
        description: <crate::builtin_tools::a2a_tools::A2AAgentsTool as crate::tools::AlephTool>::DESCRIPTION,
    },
];

/// Create a boxed tool instance by name
///
/// A name→tool table kept for ad-hoc, direct construction. The runtime does
/// not build its tools here — it goes through `BuiltinToolRegistry::with_config()`
/// → `builder/constructor/mod.rs` — and this function currently has no
/// production caller.
///
/// # Arguments
/// * `name` - Tool name (must match `BUILTIN_TOOL_DEFINITIONS`)
/// * `config` - Optional configuration for tools that need it
///
/// # Returns
/// * `Some(tool)` - Boxed tool instance if the tool exists
/// * `None` - If the tool name is unknown or requires missing config
#[must_use]
pub fn create_tool_boxed(
    name: &str,
    config: Option<&BuiltinToolConfig>,
) -> Option<Box<dyn AlephToolDyn>> {
    match name {
        "initiate_call" => Some(Box::new(
            crate::builtin_tools::call_lifecycle::InitiateCallTool::new(
                config
                    .and_then(|c| c.gateway_context.as_ref())
                    .and_then(|c| c.telecom_lifecycle())
                    .cloned(),
            ),
        )),
        "answer_call" => Some(Box::new(
            crate::builtin_tools::call_lifecycle::AnswerCallTool::new(
                config
                    .and_then(|c| c.gateway_context.as_ref())
                    .and_then(|c| c.telecom_lifecycle())
                    .cloned(),
            ),
        )),
        "hangup" => Some(Box::new(
            crate::builtin_tools::call_lifecycle::HangupTool::new(
                config
                    .and_then(|c| c.gateway_context.as_ref())
                    .and_then(|c| c.telecom_lifecycle())
                    .cloned(),
            ),
        )),
        "cancel_output" => Some(Box::new(
            crate::builtin_tools::call_lifecycle::CancelOutputTool::new(
                config
                    .and_then(|c| c.gateway_context.as_ref())
                    .and_then(|c| c.telecom_lifecycle())
                    .cloned(),
            ),
        )),
        "call_status" => Some(Box::new(
            crate::builtin_tools::call_lifecycle::CallStatusTool::new(
                config
                    .and_then(|c| c.gateway_context.as_ref())
                    .and_then(|c| c.telecom_lifecycle())
                    .cloned(),
            ),
        )),
        "workspace_document" => Some(Box::new(crate::builtin_tools::workbench::WorkbenchTool(
            config
                .and_then(|c| c.gateway_context.as_ref())
                .map(|ctx| ctx.session_store().clone()),
        ))),
        "research_contribute" => Some(Box::new(crate::builtin_tools::research::ResearchTool)),
        "search" => {
            // A live handle wins: the tool then reads every `[search]`
            // hot-apply off the swap cell. Without one the "bare key, else
            // empty" decision lives in `SearchRegistry::for_tool` — it used
            // to be written out here and again in `builder/constructor/mod.rs`,
            // under a comment saying the two must mirror each other.
            let tool = match config.and_then(|cfg| cfg.search_handle.as_ref()) {
                Some(handle) => SearchTool::with_handle(Arc::clone(handle)),
                None => SearchTool::with_registry(crate::search::SearchRegistry::for_tool(
                    None,
                    config.and_then(|cfg| cfg.tavily_api_key.as_deref()),
                )),
            };
            Some(Box::new(tool))
        }
        // The operator's SSRF allow/block lists are what `safe_fetch` exists to
        // enforce; `WebFetchTool::new()` hardcodes the default policy, whose
        // lists are empty. The sibling `google_meet` arm passes the
        // configured policy — the two arms must agree.
        "web_fetch" => Some(Box::new(
            WebFetchTool::new().with_ssrf_policy(
                config
                    .and_then(|c| c.ssrf_policy.clone())
                    .unwrap_or_default(),
            ),
        )),
        "google_meet" => Some(Box::new(
            crate::builtin_tools::google_meet::GoogleMeetTool::new(
                config.and_then(|c| c.google_meet_bridge.clone()),
                config
                    .and_then(|c| c.ssrf_policy.clone())
                    .unwrap_or_default(),
            ),
        )),
        "file_ops" => Some(Box::new(FileOpsTool::new())),
        "grep" => Some(Box::new(GrepTool::new())),
        "find" => Some(Box::new(FindTool::new())),
        "file_read" => Some(Box::new(FileReadTool::new())),
        "file_write" => Some(Box::new(FileWriteTool::new())),
        "file_edit" => Some(Box::new(FileEditTool::new())),
        "apply_patch" => Some(Box::new(ApplyPatchTool::new())),
        "bash" => Some(Box::new(BashExecTool::new())),
        "code_exec" => Some(Box::new(CodeExecTool::new())),
        crate::capability::codemode::NAME => {
            Some(Box::new(crate::capability::codemode::CodeModeTool))
        }
        crate::capability::code_workers::START => {
            Some(Box::new(crate::capability::code_workers::CodeWorkerStart))
        }
        crate::capability::code_workers::STATUS => {
            Some(Box::new(crate::capability::code_workers::CodeWorkerStatus))
        }
        crate::capability::code_workers::APPLY => {
            Some(Box::new(crate::capability::code_workers::CodeWorkerApply))
        }
        "code_check" => Some(Box::new(CodeCheckTool::new())),
        "context_status" => Some(Box::new(crate::builtin_tools::ContextStatusTool)),
        "ctx_search" => Some(Box::new(CtxSearchTool::new())),
        "recall_events" => Some(Box::new(RecallEventsTool::new())),
        "pdf_generate" => Some(Box::new(PdfGenerateTool::new())),
        "image_generate" => {
            if let Some(cfg) = config {
                if let Some(ref registry) = cfg.generation_registry {
                    return Some(Box::new(ImageGenerateTool::new(Arc::clone(registry))));
                }
            }
            None // Requires generation registry
        }
        "skill_list" => Some(Box::new(SkillListTool::default())),
        "read_config_guide" => Some(Box::new(ReadConfigGuideTool::default())),
        "config_audit" => config
            .and_then(|c| c.config.as_ref())
            .map(|cfg| Box::new(ConfigAuditTool::new(Arc::clone(cfg))) as Box<dyn AlephToolDyn>),
        "doctor" => {
            let mut tool = DoctorTool::default();
            if let Some(cfg) = config {
                if let (Some(c), Some(m)) = (&cfg.config, &cfg.shared_token_manager) {
                    tool = tool.with_runtime(Arc::clone(c), Arc::clone(m));
                }
                if let Some(mcp) = &cfg.hub_mcp_handle {
                    tool = tool.with_mcp(mcp.clone());
                }
            }
            Some(Box::new(tool))
        }
        "select_model" => Some(Box::new(SelectModelTool)),
        "self_manage" => Some(Box::new(SelfManageTool::default())),
        "hooks_manage" => Some(Box::new(
            crate::builtin_tools::hooks_manage::HooksManageTool::new(),
        )),
        "plugin_manage" => Some(Box::new(
            crate::builtin_tools::plugin_manage::PluginManageTool::new(),
        )),
        "context_plugin" => Some(Box::new(
            crate::builtin_tools::context_plugin::ContextPluginTool,
        )),
        "desktop" => Some(Box::new(DesktopTool::new())),
        "desktop_ax_query_focused" => Some(Box::new(DesktopAxQueryFocused::new())),
        "desktop_ax_query_tree" => Some(Box::new(DesktopAxQueryTree::new())),
        "desktop_ax_query_by_role" => Some(Box::new(DesktopAxQueryByRole::new())),
        "desktop_ax_snapshot" => Some(Box::new(DesktopAxSnapshot::new())),
        "desktop_som" => Some(Box::new(DesktopSom::new())),
        "desktop_gui_locate" => Some(Box::new(DesktopGuiLocate::new())),
        "desktop_check_permissions" => Some(Box::new(DesktopCheckPermissions::new())),
        "vault_store" => config
            .and_then(|c| c.shared_token_manager.as_ref())
            .map(|mgr| Box::new(VaultStoreTool::new(Arc::clone(mgr))) as Box<dyn AlephToolDyn>),
        // Takes the gateway's own store `Arc` and nothing else — that instance
        // is the one carrying the event bus, so the mutating verbs announce
        // themselves to open Panels. A store opened here would work and stay
        // silent.
        "workspace_manage" => config
            .and_then(|c| c.workspace_manager.as_ref())
            .map(|store| {
                Box::new(
                    crate::builtin_tools::workspace_manage::WorkspaceManageTool::new(Arc::clone(
                        store,
                    )),
                ) as Box<dyn AlephToolDyn>
            }),
        // Same rule as workspace_manage: only the injected store carries the
        // event bus, so a store opened here would mutate silently.
        "canvas" => config.and_then(|c| c.canvas_store.as_ref()).map(|store| {
            Box::new(crate::builtin_tools::canvas::CanvasTool::new(Arc::clone(
                store,
            ))) as Box<dyn AlephToolDyn>
        }),
        // Sessions tools require gateway_context and caller_agent_id at runtime,
        // so they cannot be created via create_tool_boxed. They are created
        // dynamically in BuiltinToolRegistry::execute_tool().
        "session_list" | "session_send" => None,
        // Session new tool requires SessionManager (from gateway_context) at runtime
        "session_new" => None,
        // Session compact tool requires SessionManager (from gateway_context) at runtime
        "session_compact" => None,
        // The tool resolves its authorized session from the host frame at call time.
        "session_decompress" => Some(Box::new(crate::builtin_tools::SessionDecompressTool::new())),
        // Session set-topic tool requires SessionManager (from gateway_context) at runtime
        "session_rename" => None,
        // Session set-mode tool requires SessionManager (from gateway_context) at runtime
        "session_set_mode" => None,
        // Session search tool requires SessionManager at runtime
        "session_search" => None,
        // Remember tool requires MemoryContextProvider (per-agent CuratedMemoryStore)
        // and is built fresh per call from session context — same pattern as session_search.
        "remember" => None,
        // node_invoke requires the gateway NodeRegistry, injected at boot via
        // set_node_registry; built fresh per call — same pattern as remember.
        "node_invoke" => None,
        // node_list / node_invoke_many require the same deferred NodeRegistry.
        "node_list" | "node_invoke_many" => None,
        // node_manage additionally needs the SecurityStore (device records);
        // both are injected at boot, so it is built fresh per call too.
        "node_manage" => None,
        // node_file requires the gateway NodeRegistry, injected at boot via
        // set_node_registry; built fresh per call — same pattern as node_invoke.
        "node_file" => None,
        // agent_identity reads the process-global ledger installed at boot
        // (`identity::install_from`), the same shape as
        // `session::service::global_session_service` — so it needs no injected
        // handle and no deferred-dependency plumbing at all.
        "agent_identity" => Some(Box::new(
            crate::builtin_tools::agent_identity::AgentIdentityTool::new(),
        )),
        // Cron management tool requires SharedCronService at runtime
        "cron_manage" => None,
        // ask_user requires ChannelRegistry + ClarificationManager, injected
        // after construction — built per call in BuiltinToolRegistry.
        "ask_user" => None,
        // Heartbeat management tools require SharedHeartbeatService at runtime
        "heartbeat_list" | "heartbeat_create" | "heartbeat_update" | "heartbeat_delete"
        | "heartbeat_toggle" => None,
        // Heartbeat report tool — always available (no dependencies)
        "heartbeat_report" => Some(Box::new(
            crate::builtin_tools::heartbeat_manage::HeartbeatReportTool,
        )),
        // Agent management tools are created dynamically in
        // BuiltinToolRegistry::with_config() — agent_create/list/delete/switch
        // need agent_registry + workspace_manager; agent_info builds its own
        // catalog.
        "agent_create" | "agent_list" | "agent_delete" | "agent_switch" | "agent_unbind"
        | "agent_update" | "agent_info" => None,
        // self_config requires the per-agent agent_id, injected at construction time
        // in BuiltinToolRegistry — cannot be created standalone here.
        "self_config" => None,
        // list_models needs the injected config + vault handles (provider/credential
        // state), bound at BuiltinToolRegistry construction — not standalone here.
        "list_models" => None,
        // runtime_manage reads the ledger + config from process-global paths
        // (get_runtimes_dir / Config::load), like doctor — no injected handle
        // needed, so it gets a real construction arm here.
        "runtime_manage" => Some(Box::new(
            crate::builtin_tools::runtime_manage::RuntimeManageTool::new(),
        ) as Box<dyn AlephToolDyn>),
        // Media tools — require MediaPipeline
        "media_understand" => config
            .and_then(|c| c.media_pipeline.as_ref())
            .map(|pipeline| {
                Box::new(crate::builtin_tools::media_tools::MediaUnderstandTool::new(
                    Arc::clone(pipeline),
                )) as Box<dyn AlephToolDyn>
            }),
        "audio_transcribe" => config
            .and_then(|c| c.media_pipeline.as_ref())
            .map(|pipeline| {
                Box::new(crate::builtin_tools::media_tools::AudioTranscribeTool::new(
                    Arc::clone(pipeline),
                )) as Box<dyn AlephToolDyn>
            }),
        "document_extract" => config
            .and_then(|c| c.media_pipeline.as_ref())
            .map(|pipeline| {
                Box::new(crate::builtin_tools::media_tools::DocumentExtractTool::new(
                    Arc::clone(pipeline),
                )) as Box<dyn AlephToolDyn>
            }),
        "media_send" => Some(Box::new(
            crate::builtin_tools::media_send::MediaSendTool::new(
                config
                    .and_then(|c| c.ssrf_policy.clone())
                    .unwrap_or_default(),
            ),
        )),
        "artifact_publish" => Some(Box::new(
            crate::builtin_tools::artifact_publish::ArtifactPublishTool::new(),
        )),
        // Team management tools require TeamStore at runtime,
        // created dynamically in BuiltinToolRegistry::with_config().
        "team_create"
        | "team_delegate"
        | "team_status"
        | "team_disband"
        | "team_set_protocol"
        | "team_member_add"
        | "team_member_remove"
        | "team_digest"
        | "team_from_template"
        | "team_snapshot"
        | "team_usage"
        | "team_acp_member"
        | "team_workflow_canvas"
        | "workflow_step_review"
        | "swarm"
        | "workflow"
        | "message_send"
        | "inbox_read"
        | "plan_submit"
        | "plan_resolve"
        | "lifecycle_idle"
        | "lifecycle_request_shutdown"
        | "lifecycle_resolve_shutdown" => None,
        // Task coordination tools require CoordTaskStore at runtime,
        // created dynamically in BuiltinToolRegistry::with_config().
        "task_create" | "task_update" | "task_list" | "task_wait" | "task_comment" => None,
        // Task artifact tools require ArtifactStore + current_agent_id at runtime,
        // created dynamically in BuiltinToolRegistry::with_config().
        "task_submit" | "task_read_artifact" => None,
        "task_review" => None,
        // Session collaboration tools require SessionCoordinator / SessionStore at runtime,
        // created dynamically in BuiltinToolRegistry::with_config().
        "session_collaborate" | "session_turn" | "session_read" => None,
        // Browser tools are intentionally NOT built here (same rationale as
        // goal/loop below): they require the live `ProfileManager` plus the
        // approval policy and vision bridge wired by the BuiltinToolRegistry
        // constructor. This session-less path would produce tools without the
        // approval gate — a security-relevant half-assembly — so they fall
        // through to `None`.
        "browser_open" | "browser_companion" | "browser_click" | "browser_type"
        | "browser_screenshot" | "browser_snapshot" | "browser_navigate" | "browser_tabs"
        | "browser_select" | "browser_evaluate" | "browser_fill_form" | "browser_press_key"
        | "browser_wait_for" | "browser_exec" | "browser_console" | "browser_hover"
        | "browser_scroll" | "browser_pdf" | "browser_record" | "browser_qa"
        | "browser_network" | "browser_dialog" | "browser_drag" | "browser_upload"
        | "browser_resize" | "browser_emulate" | "browser_cookies" | "browser_session"
        | "browser_profile" => None,
        // Skill management tools — always available
        // Phase 2: share the process-wide initialized SkillSystem so
        // skill_status/install/manage see the same registry as the gateway.
        "skill_status" => Some(Box::new(
            crate::builtin_tools::skill_status::SkillStatusTool::new(
                crate::skill::shared_skill_system().clone(),
            ),
        )),
        "skill_install" => Some(Box::new(
            crate::builtin_tools::skill_install::SkillInstallTool::new(
                crate::skill::shared_skill_system().clone(),
            ),
        )),
        "skill_manage" => Some(Box::new(
            crate::builtin_tools::skill_manage::SkillManageTool::new(
                crate::skill::shared_skill_system().clone(),
            ),
        )),
        // `goal` and `loop` are intentionally NOT built here: both hard-require a
        // live per-session binding (`GoalTool`/`LoopTool::call` error on an empty
        // session), which this session-less fallback path cannot supply — building
        // them here yields a present-but-100%-broken tool. The live agent loop
        // wires them with a session via the BuiltinToolRegistry builder
        // constructor; an unconfigured name falls through to `_ => None` (skipped),
        // which is strictly better than surfacing an always-erroring tool.
        // Strategy tool — backed by the process-global StrategyStore
        // (init_global at boot). None before boot.
        "strategy" => crate::strategy::global().map(|store| {
            Box::new(crate::builtin_tools::StrategyTool::new(store)) as Box<dyn AlephToolDyn>
        }),
        // Memory lifecycle & knowledge-wiki tools require a memory backend / wiki /
        // profile synthesizer + per-session context — built dynamically in
        // BuiltinToolRegistry::with_config(), same as note_manage below.
        "memory_runtime_status"
        | "memory_runtime_start"
        | "memory_runtime_stop"
        | "memory_reflect"
        | "recall_context"
        | "memory_trace"
        | "governance_metrics"
        | "note_orient"
        | "note_schema"
        | "user_profile"
        | "session_complete"
        | "flag_user_correction" => None,
        // note_manage requires memory backend — cannot create standalone fallback
        "note_manage" => None,
        _ => None,
    }
}

/// Brings the trait consts named by [`REGISTRY_ONLY_DESCRIPTIONS`] into scope
/// exactly the way `builder/core_tools.rs` has them, so the bytes measured
/// resolve to the same const the registration passes.
///
/// Not test-gated: the table below is read at runtime now (the Panel's tool
/// schema resolves every description through it), so the trait consts it
/// names have to resolve in a production build too.
use crate::tools::AlephTool as _;

/// Tools the registry constructor registers that this catalog does NOT
/// list — and whose descriptions reach the model exactly as a catalog
/// entry's does.
///
/// `agent_init` builds the model's tool list from `BUILTIN_TOOL_DEFINITIONS`
/// and then completes it from `BuiltinToolRegistry::unified_tools()`, so a
/// `reg(tools, "goal", GoalTool::DESCRIPTION, …)` in
/// `builder/core_tools.rs` ships its full description on every request even
/// though no entry here names it. Registry-only registration is an accepted
/// pattern (see `tool_catalog_init.rs`) — being unmeasured is not.
///
/// By direct const reference, never by literal. This is the same rule
/// `no_catalog_entry_inlines_its_description` enforces on the catalog, for
/// the same reason: a literal here would measure bytes that have stopped
/// being the bytes actually sent, and the ratchet would go on passing.
///
/// Kept honest from both sides by `every_registered_core_tool_is_accounted`:
/// a new `reg(` name that is in neither table fails by name, and an entry
/// here that no longer corresponds to a registration fails too (a stale
/// const inflates the ceiling with bytes nobody sends).
///
/// `pub(crate)`, and NOT test-gated: `crate::executor::builtin_tool_description`
/// reads this table at runtime. It was test-only until the Panel's tool
/// schema asked the catalog for a description and got "" back for every tool
/// listed here — a blank description for a tool the registry really
/// registers, because the catalog is not the only place a description
/// lives.
///
/// The byte ratchet is not the only guard that was blind to this surface:
/// `thinker::prompt_contract::no_sentence_is_stated_twice` scans the same
/// shipped text for duplication and ingested only `BUILTIN_TOOL_DEFINITIONS`.
/// It reads this table rather than keeping its own list — a second list is
/// the exact failure this table exists to prevent, one layer up.
pub(crate) const REGISTRY_ONLY_DESCRIPTIONS: &[(&str, &str)] = &[
    ("pim", crate::builtin_tools::PimTool::DESCRIPTION),
    (
        "pr_delegation",
        crate::builtin_tools::pr_delegation::PrDelegationTool::DESCRIPTION,
    ),
    ("system", crate::builtin_tools::SystemTool::DESCRIPTION),
    (
        "automation",
        crate::builtin_tools::AutomationTool::DESCRIPTION,
    ),
    (
        crate::builtin_tools::shell_access::ShellAccessTool::NAME,
        crate::builtin_tools::shell_access::ShellAccessTool::DESCRIPTION,
    ),
    (
        "permission",
        crate::builtin_tools::PermissionTool::DESCRIPTION,
    ),
    ("media", crate::builtin_tools::MediaTool::DESCRIPTION),
    (
        "scratchpad",
        crate::builtin_tools::ScratchpadTool::DESCRIPTION,
    ),
    ("goal", crate::builtin_tools::GoalTool::DESCRIPTION),
    ("loop", crate::builtin_tools::LoopTool::DESCRIPTION),
    (
        "loop_graph",
        crate::builtin_tools::LoopGraphTool::DESCRIPTION,
    ),
    ("strategy", crate::builtin_tools::StrategyTool::DESCRIPTION),
    // The eight names below are registered via `reg(tools, "name", …)` in
    // `builder/optional_tools.rs` (the conditional-registration sibling of
    // `builder/core_tools.rs`). They never appeared in the table above
    // because the `every_registered_core_tool_is_accounted` ratchet only
    // scanned `core_tools.rs` — a blind spot that let their description
    // bytes ship on every request unbounded. The sibling registration path
    // is now part of the same census, so an omission here fails by name.
    (
        "audio_generate",
        crate::builtin_tools::generation::AudioGenerateTool::DESCRIPTION,
    ),
    (
        "video_generate",
        crate::builtin_tools::generation::VideoGenerateTool::DESCRIPTION,
    ),
    (
        "speech_generate",
        crate::builtin_tools::generation::SpeechGenerateTool::DESCRIPTION,
    ),
    (
        "channel_directory",
        crate::builtin_tools::channel_directory::ChannelDirectoryTool::DESCRIPTION,
    ),
    (
        "channel_message",
        crate::builtin_tools::channel_message::ChannelMessageTool::DESCRIPTION,
    ),
    (
        "channel_outbox",
        crate::builtin_tools::channel_outbox::ChannelOutboxTool::DESCRIPTION,
    ),
    (
        "voice_mode_set",
        crate::builtin_tools::voice_tools::VoiceModeSetTool::DESCRIPTION,
    ),
    (
        "local_voice",
        crate::builtin_tools::voice_tools::LocalVoiceTool::DESCRIPTION,
    ),
    // `acp_session_control` is the third ACP harness surface (sibling of
    // `acp_delegate` / `acp_switch`, which the catalog carries). It
    // registers via a direct `tools.insert("acp_session_control", …)` in
    // `builder/constructor/agent_acp_tools.rs` rather than `reg(`, so the
    // reg-census misses it; the constructor-direct census below picks it
    // up.
    (
        "acp_session_control",
        crate::builtin_tools::acp_tools::AcpSessionControlTool::DESCRIPTION,
    ),
    // The two team tools below are registered by a constructor-direct
    // `tools.insert("name".to_string(), …)` in
    // `builder/constructor/coord_team_tools.rs` — the third registration
    // shape, which the `reg(`-scanner misses for the same reason the
    // constructor-direct census above exists. Their descriptions ship on
    // every request that lists them, so this table has to name them.
    (
        "team_task_control",
        <crate::builtin_tools::team::TeamTaskControlTool as crate::tools::AlephTool>::DESCRIPTION,
    ),
    (
        "task_exit_journal",
        <crate::builtin_tools::team::TaskExitJournalTool as crate::tools::AlephTool>::DESCRIPTION,
    ),
    // The capability runtime's diagnostic surface, registered by the
    // constructor under the name its own definition dictates. It was
    // missing from the catalog AND from this table, so its description
    // reached nobody — and the Panel could not list it at all.
    (
        "capability_projection_diagnostics",
        crate::builtin_tools::capability_projection_diagnostics::DiagnosticTool::DESCRIPTION,
    ),
];

/// Tools the **per-request tool service** appends to the model's list beside
/// the registry snapshot — a third registration shape, measured by neither
/// table above until now.
///
/// `ScopedToolService::list()` builds its definitions from the
/// `LoopToolRegistry` snapshot and then *pushes* extra ones that were attached
/// to the service itself (`with_subagent_tool`). Such a tool is in neither
/// `BUILTIN_TOOL_DEFINITIONS` nor `builder/core_tools.rs`: it never reaches a
/// `reg(` site, so `every_registered_core_tool_is_accounted` cannot see it,
/// and adding it to `REGISTRY_ONLY_DESCRIPTIONS` would be a lie in the other
/// direction — that table's staleness half asserts every entry IS registered
/// in `core_tools.rs`, so the entry would fail as stale on the way in.
///
/// This is the same lesson the 2026-08-10 repointing recorded, arriving for
/// the third time in the same place: *the question is never whether the rule
/// is right, it is how many registration shapes the guard recognises.* The
/// catalog was shape one, `reg(` shape two, and this is shape three.
///
/// Entries are `(wire name, description const, schema constructor)`. By direct
/// const/fn reference, never a literal — for the reason spelled out on
/// `REGISTRY_ONLY_DESCRIPTIONS`: a literal here measures bytes that have
/// stopped being the bytes actually sent, and the ratchet goes on passing.
///
/// Unlike the other two surfaces this one carries its **schema** too, and that
/// is not symmetry for its own sake: `subagent` is in `default_core_tools()`,
/// so progressive disclosure never collapses it and the full schema ships on
/// every request the tool is attached to. See `NON_CATALOG_SCHEMA_CEILING_BYTES`
/// for what that bound does and does not cover.
///
/// Kept honest by `every_injected_tool_is_accounted`, which reads the
/// injection site in `tools/scoped/mod.rs` — at runtime an injected definition
/// and a registry one are the same struct, so the push site is the only
/// witness.
#[cfg(test)]
pub(crate) const INJECTED_TOOL_DESCRIPTIONS: &[(&str, &str, fn() -> serde_json::Value)] = &[(
    crate::agents::subagent_tool::SUBAGENT_TOOL_NAME,
    crate::agents::subagent_tool::SubagentTool::DESCRIPTION,
    crate::agents::subagent_tool::SubagentTool::schema_value,
)];

/// Tools the **MCP bridge** installs straight into the process-wide
/// `ToolHandlerRegistry` — the fourth registration shape.
///
/// `mcp/tool_bridge.rs::reconcile_capability_tools` registers these against a capability
/// gate (a connected server actually offering resources / prompts / a
/// non-stdio transport), and `run_loop` snapshots that registry into every
/// request's `LoopToolRegistry`. So they are in no catalog, reach no `reg(`
/// site, and are pushed by no tool service: all three censuses above are
/// structurally blind to them, which is exactly how six tools shipped their
/// descriptions unmeasured.
///
/// Entries are `(wire name, description const, schema constructor)`, by direct
/// const/fn reference for the reason `REGISTRY_ONLY_DESCRIPTIONS` states. The
/// name comes from `tool_bridge`'s own const rather than a literal here, so the
/// census below compares this table against the registration site by VALUE and
/// a rename cannot leave the two agreeing on a name nobody uses.
///
/// These are gated, not unconditional — an install with no MCP server pays none
/// of it. That ranks them below the other three surfaces; it does not make them
/// free, and a ceiling that omitted them would still be reporting a smaller
/// surface than the one being paid for.
#[cfg(test)]
pub(crate) const BRIDGE_TOOL_DESCRIPTIONS: &[(&str, &str, fn() -> serde_json::Value)] = &[
    (
        crate::mcp::tool_bridge::RESOURCE_TOOL,
        crate::builtin_tools::mcp_resource::McpReadResourceTool::DESCRIPTION,
        crate::builtin_tools::mcp_resource::McpReadResourceTool::schema_value,
    ),
    (
        crate::mcp::tool_bridge::RESOURCE_LIST_TOOL,
        crate::builtin_tools::mcp_resource::McpListResourcesTool::DESCRIPTION,
        crate::builtin_tools::mcp_resource::McpListResourcesTool::schema_value,
    ),
    (
        crate::mcp::tool_bridge::RESOURCE_TEMPLATE_LIST_TOOL,
        crate::builtin_tools::mcp_resource::McpListResourceTemplatesTool::DESCRIPTION,
        crate::builtin_tools::mcp_resource::McpListResourceTemplatesTool::schema_value,
    ),
    (
        crate::mcp::tool_bridge::PROMPT_TOOL,
        crate::builtin_tools::mcp_prompt::McpGetPromptTool::DESCRIPTION,
        crate::builtin_tools::mcp_prompt::McpGetPromptTool::schema_value,
    ),
    (
        crate::mcp::tool_bridge::PROMPT_LIST_TOOL,
        crate::builtin_tools::mcp_prompt::McpListPromptsTool::DESCRIPTION,
        crate::builtin_tools::mcp_prompt::McpListPromptsTool::schema_value,
    ),
    (
        crate::mcp::tool_bridge::LOGIN_TOOL,
        crate::builtin_tools::mcp_login::McpLoginTool::DESCRIPTION,
        crate::builtin_tools::mcp_login::McpLoginTool::schema_value,
    ),
];

/// Names the constructor-direct inserts that pass a wire name to the
/// runtime map — the third registration shape, used when the tool's own
/// `AlephTool::definition()` would otherwise dictate the wire name. Two
/// forms qualify: the literal `tools.insert("name".to_string(), ut)` and
/// the `tools.insert(td.name.clone(), ut)` that inserts the name the
/// definition dictates (the census cannot read either form out of the
/// source, which is why the list is explicit). Pinning them here keeps the
/// completeness ratchet above honest in both directions (an omitted
/// constructor-direct insert fails as unaccounted; a name here that no longer
/// appears in any constructor file fails as stale, the same shape
/// `every_registered_core_tool_is_accounted` runs against the `reg(` sites).
#[cfg(test)]
const REG_INSERTED_NAMES: &[&str] = &[
    "acp_session_control",
    "capability_projection_diagnostics",
    "task_exit_journal",
    "team_task_control",
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Every tool the per-request tool service injects is measured.
    ///
    /// Like `every_registered_core_tool_is_accounted`, this has to read the
    /// source: at runtime an injected `ToolDefinition` and a registry-derived
    /// one are the same struct in the same vector, so nothing observable says
    /// "these bytes are outside the ceiling". The push site is the only
    /// witness.
    ///
    /// **The shape it recognises** — and therefore the shape it does not — is
    /// `defs.push(Self::<tool>_definition(…))` in `ScopedToolService`. That is
    /// the mechanism by which a definition joins the model's list without
    /// coming from the registry snapshot. A future injected tool that arrives
    /// by some other form (`defs.extend`, a differently-named constructor) is
    /// outside this scan's field of view; a constructor that merely breaks the
    /// `<tool>_definition` naming convention fails LOUDLY here as unaccounted,
    /// which is the safe direction.
    ///
    /// `describe()` uses the same constructor and is deliberately not an
    /// anchor: a tool reachable only through `describe()` is not in the list
    /// the model is sent, so it costs nothing per request.
    #[test]
    fn every_injected_tool_is_accounted() {
        // CRLF-safe: strip carriage returns before any matching, so a Windows
        // checkout scans the same bytes a Unix one does. (The separator here
        // is not newline-anchored either — see the same note on
        // `every_registered_core_tool_is_accounted`.)
        let src = include_str!("../../tools/scoped/mod.rs").replace('\r', "");

        const OPENER: &str = "defs.push(Self::";
        let openers = src.lines().filter(|l| l.trim().starts_with(OPENER)).count();

        let mut injected: Vec<String> = Vec::new();
        let mut matched = 0usize;
        for line in src.lines().map(str::trim) {
            let Some(rest) = line.strip_prefix(OPENER) else {
                continue;
            };
            let Some(stem) = rest
                .split('(')
                .next()
                .and_then(|ctor| ctor.strip_suffix("_definition"))
            else {
                continue;
            };
            matched += 1;
            if !injected.iter().any(|n| n == stem) {
                injected.push(stem.to_string());
            }
        }

        // Non-vacuity, both halves. A scan that stopped seeing the injection
        // sites certifies nothing, and it would fail SILENTLY — the
        // unaccounted list below would simply come back empty.
        assert_eq!(
            matched, openers,
            "the source scan matched {matched} constructors for {openers} `{OPENER}` sites in \
             tools/scoped/mod.rs — it is no longer reading every injection, so the checks below \
             prove nothing"
        );
        assert!(
            !injected.is_empty(),
            "no injected tool found in tools/scoped/mod.rs — the scan is looking at the wrong \
             shape, and an empty census cannot fail"
        );

        let unaccounted: Vec<&str> = injected
            .iter()
            .map(String::as_str)
            .filter(|stem| !INJECTED_TOOL_DESCRIPTIONS.iter().any(|(n, ..)| n == stem))
            .collect();
        assert!(
            unaccounted.is_empty(),
            "these tools are pushed onto the model's tool list by ScopedToolService but appear \
             in no measured table. Their description ships on every request that attaches them, \
             and their schema too when they are in `default_core_tools()`, so they spend \
             per-request bytes that nothing bounds. Add each to INJECTED_TOOL_DESCRIPTIONS by \
             direct const/fn reference (never a literal), then re-measure both ceilings: \
             {unaccounted:?}"
        );

        let stale: Vec<&str> = INJECTED_TOOL_DESCRIPTIONS
            .iter()
            .map(|(name, ..)| *name)
            .filter(|name| !injected.iter().any(|i| i == name))
            .collect();
        assert!(
            stale.is_empty(),
            "these entries in INJECTED_TOOL_DESCRIPTIONS are no longer pushed in \
             tools/scoped/mod.rs — they charge the ceilings for bytes that no longer ship, which \
             leaves room for real growth to slip under: {stale:?}"
        );

        // A name in two tables is counted twice, and a ceiling that double-counts
        // is that much looser than it reads — the same failure
        // `every_registered_core_tool_is_accounted` checks for on its own pair.
        let doubled: Vec<&str> = INJECTED_TOOL_DESCRIPTIONS
            .iter()
            .map(|(name, ..)| *name)
            .filter(|name| {
                BUILTIN_TOOL_DEFINITIONS.iter().any(|d| d.name == *name)
                    || REGISTRY_ONLY_DESCRIPTIONS.iter().any(|(n, _)| n == name)
            })
            .collect();
        assert!(
            doubled.is_empty(),
            "these tools are in INJECTED_TOOL_DESCRIPTIONS and also in one of the other two \
             measured tables, so the ratchet counts their description twice: {doubled:?}"
        );
    }

    /// No entry may spell its description out here — see the module invariant.
    ///
    /// This has to be a source-level assertion. Nothing at runtime can tell a
    /// description that came from `SomeTool::DESCRIPTION` apart from a literal
    /// that happens to hold the same bytes today, and the failure mode is
    /// precisely that they *stop* holding the same bytes while every test stays
    /// green. `include_str!` is the only witness to which one was written.
    #[test]
    fn no_catalog_entry_inlines_its_description() {
        let src = include_str!("definitions.rs");

        // Scope the scan to the catalog body so a future `description:`
        // field added OUTSIDE the catalog (e.g. a private helper struct)
        // does not make the count drift. The catalog constant's body is
        // bounded by the first `];` after the constant's start; every
        // scan site inside that body is an entry, no more.
        let start = src
            .find("pub const BUILTIN_TOOL_DEFINITIONS")
            .expect("catalog constant present");
        let end = src[start..]
            .find("];")
            .map(|i| start + i)
            .expect("catalog terminator present");
        let catalog_src = &src[start..=end];

        // Scan statements, not lines: rustfmt wraps a long path onto the line
        // after `description:`, and a line-only scan reads that as a value with
        // no const in it. Accumulate from the field name to the terminating
        // comma so both shapes are one site.
        let mut sites: Vec<String> = Vec::new();
        let mut pending: Option<String> = None;
        for line in catalog_src.lines().map(str::trim) {
            match pending.as_mut() {
                Some(acc) => {
                    acc.push(' ');
                    acc.push_str(line);
                }
                None if line.starts_with("description:") => pending = Some(line.to_string()),
                None => continue,
            }
            let done = pending.as_ref().is_some_and(|acc| acc.ends_with(','));
            if done {
                sites.push(pending.take().unwrap_or_default());
            }
        }

        // The scan must see exactly one site per entry. If an entry is ever
        // written in a shape this scan does not match, the count drifts and the
        // offender check below would be certifying a surface that no longer
        // covers the catalog — passing by not looking, which is the failure
        // this whole invariant exists to prevent.
        assert_eq!(
            sites.len(),
            BUILTIN_TOOL_DEFINITIONS.len(),
            "the source scan found {} `description:` sites for {} catalog entries — it is no \
             longer reading every entry, so the check below proves nothing",
            sites.len(),
            BUILTIN_TOOL_DEFINITIONS.len()
        );

        let offenders: Vec<&str> = sites
            .iter()
            .map(String::as_str)
            .filter(|site| !site.contains("DESCRIPTION"))
            .collect();
        assert!(
            offenders.is_empty(),
            "these entries inline their description instead of referencing the tool's own \
             `DESCRIPTION` const. A literal here does not duplicate that const — it replaces \
             it, and the model receives this text instead of anything the tool documents. If \
             the tool has no `DESCRIPTION` const, add one (see `NoteOrientTool`) and point \
             both this catalog and the registry constructor at it:\n{}",
            offenders.join("\n")
        );
    }

    /// A tool may not spell its description out as two separate literals.
    ///
    /// Nine tools carried theirs twice: a `pub const DESCRIPTION` on the
    /// inherent impl — which `builder/core_tools.rs` hands to the registry
    /// map — and a second literal on the `AlephTool` impl, which this catalog
    /// references. Two of the nine had already drifted apart: `pdf_generate`
    /// (927 B inherent vs 586 B trait) and `image_generate` (109 B vs 70 B).
    /// Nothing failed, and nothing could: `agent_init` builds the model's tool
    /// list from `BUILTIN_TOOL_DEFINITIONS` first and appends registry-map
    /// entries only for names not already present, so for a catalogued tool
    /// the trait copy is the one that ships and the inherent copy is text no
    /// model ever reads — while still reading, to anyone editing the file,
    /// like the description.
    ///
    /// `ApplyPatchTool` and `CodeExecTool` already wrote the shape this
    /// enforces, and it is the whole fix:
    /// `const DESCRIPTION: &'static str = Self::DESCRIPTION;`.
    ///
    /// Source-level for the same reason as
    /// `no_catalog_entry_inlines_its_description`: at runtime two literals
    /// holding equal bytes are indistinguishable from one const read twice,
    /// and equal-today is precisely the state that decays.
    #[test]
    fn no_tool_declares_two_description_literals() {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        walk(&root, &mut files);
        files.sort();

        // owner (`file::Type`) -> declarations as (is_trait_impl, is_literal)
        let mut by_owner: std::collections::BTreeMap<String, Vec<(bool, bool)>> =
            std::collections::BTreeMap::new();
        let mut seen = 0usize;

        for file in &files {
            let Ok(text) = std::fs::read_to_string(file) else {
                continue;
            };
            let rel = file
                .strip_prefix(env!("CARGO_MANIFEST_DIR"))
                .unwrap_or(file)
                .to_string_lossy()
                .replace('\\', "/");
            // `trim_end_matches('\r')` rather than splitting on "\n": this repo
            // is checked out CRLF on Windows, and a scanner that anchors on
            // "\n" there matches nothing and reports green.
            let lines: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r')).collect();

            let mut current: Option<(String, bool)> = None;
            for (i, line) in lines.iter().enumerate() {
                let code = line.trim_start();
                // Comments are documentation, not code: a `///` example that
                // shows a DESCRIPTION const is not a second declaration.
                if code.starts_with("//") || code.starts_with('*') {
                    continue;
                }
                if let Some(rest) = code.strip_prefix("impl") {
                    if rest.starts_with(' ') || rest.starts_with('<') {
                        let rest = rest.trim_start();
                        let rest = match rest.strip_prefix('<') {
                            Some(generics) => match generics.find('>') {
                                Some(end) => &generics[end + 1..],
                                None => generics,
                            },
                            None => rest,
                        };
                        let head = rest.split('{').next().unwrap_or(rest).trim();
                        let (ty, is_trait) = match head.split_once(" for ") {
                            Some((_, ty)) => (ty, true),
                            None => (head, false),
                        };
                        let ty = ty.split('<').next().unwrap_or(ty).trim();
                        current = (!ty.is_empty()).then(|| (ty.to_string(), is_trait));
                    }
                    continue;
                }
                if !code.contains("const DESCRIPTION") || !code.contains('=') {
                    // The bare `const DESCRIPTION: &'static str;` on the trait
                    // itself declares nothing and has no value to duplicate.
                    continue;
                }
                let Some((ty, is_trait)) = current.clone() else {
                    continue;
                };
                // The value sits after `=` on this line, or rustfmt wrapped it
                // onto the next one.
                let value = code
                    .split_once('=')
                    .map(|(_, v)| v.trim().to_string())
                    .filter(|v| !v.is_empty())
                    .or_else(|| lines.get(i + 1).map(|l| l.trim().to_string()))
                    .unwrap_or_default();
                // A value that spells its own text is a second literal.
                // `concat!(...)` composes literals into one, so it counts:
                // the trait-side owners of `bash`, `channel_outbox` and
                // `desktop_check_permissions` write their description that
                // way, and reading them as "no literal" let a later inherent
                // literal for one of them slip past. Only a value that
                // *points* elsewhere (`Self::DESCRIPTION`) is not a literal.
                let is_literal = value.starts_with('"')
                    || value.starts_with("r\"")
                    || value.starts_with("r#")
                    || value.starts_with("concat!");
                seen += 1;
                by_owner
                    .entry(format!("{rel}::{ty}"))
                    .or_default()
                    .push((is_trait, is_literal));
            }
        }

        // Without this the check can pass by not looking — the failure mode
        // every source-level guard here has hit at least once.
        assert!(
            seen > 40,
            "the scan found only {seen} `const DESCRIPTION` declarations under src/ — it has \
             stopped reading the tool sources, so the check below proves nothing"
        );

        // The trait-side `concat!` owners are exactly what the scanner used
        // to read as "not a literal". If that classification regresses, the
        // check below goes green for the wrong reason, so pin the floor.
        let trait_side_literals = by_owner
            .values()
            .flat_map(|decls| decls.iter())
            .filter(|(is_trait, lit)| *is_trait && *lit)
            .count();
        assert!(
            trait_side_literals >= 1,
            "the scan found no trait-side description literal — the `concat!` owners are read as \
             non-literals again, so the duplicate-literal check below is blind"
        );

        let offenders: Vec<String> = by_owner
            .into_iter()
            .filter(|(_, decls)| {
                decls.iter().any(|(is_trait, lit)| !is_trait && *lit)
                    && decls.iter().any(|(is_trait, lit)| *is_trait && *lit)
            })
            .map(|(owner, _)| owner)
            .collect();

        assert!(
            offenders.is_empty(),
            "these tools write their description as two independent literals — an inherent \
             `DESCRIPTION` const and a second one on the `AlephTool` impl. Only one of the two \
             reaches the model, and the other is free to drift without any test noticing. Point \
             the trait impl at the inherent const instead:\n    \
             const DESCRIPTION: &'static str = Self::DESCRIPTION;\noffenders: {offenders:#?}"
        );
    }

    /// Total description bytes the builtin tool surface puts in every request.
    ///
    /// Covers `BUILTIN_TOOL_DEFINITIONS` **plus** `REGISTRY_ONLY_DESCRIPTIONS`
    /// — the model's tool list is assembled from both, so a ceiling over only
    /// the catalog bounds a surface smaller than the one being paid for. The
    /// `CATALOG_` in the name is now narrower than what is measured; it is
    /// kept because the rounds recorded below, `doctor.rs`, and the criteria
    /// list all refer to this constant and its test by name.
    ///
    /// Measured, not computed: `cargo test catalog_description_bytes` prints the
    /// live number on failure. Raising it is a real cost — descriptions ship
    /// with the tool list, and `[tools] core` is non-empty by default while
    /// `truncate_tool_descriptions` is not, so a non-core tool's schema is
    /// collapsed but its **description is sent in full**. There is no mode in
    /// which these bytes are free.
    ///
    /// Before raising, answer the same three questions the harness budget asks:
    /// 1. Is this a runtime fact the model cannot infer (an action name, a
    ///    platform gate, a refusal condition), or is it teaching a strong model
    ///    how to think? The second belongs nowhere.
    /// 2. Would a stronger model still need it? Few-shot example blocks are the
    ///    usual answer of "no" — the schema already carries the parameters, and
    ///    examples become a cage (R9).
    /// 3. Does some other tool already say it? `no_sentence_is_stated_twice`
    ///    catches exact repeats; near-repeats it cannot see are still waste.
    ///
    /// History: 2026-08-04, the sweep that pointed all 155 entries at their
    /// tools' consts. 29,854 B -> 81,274 B, and the increase is the point: 143
    /// of the 155 entries were terse literals totalling 13,508 B that shadowed
    /// 64,866 B of documentation the tools had written and the model had never
    /// been shown. Trimmed in the same pass, under the questions above: the
    /// `desktop` and `bash` few-shot example blocks (-1,756 B), one `bash`
    /// sentence reworded from an instruction into the runtime fact behind it
    /// (-88 B), and four copies of the AX platform-support sentence down to
    /// one (-690 B).
    ///
    /// 2026-08-05, the self-config/doctor round: 81,274 -> 81,270 B. `doctor`
    /// gained four checks (disk space, duplicate daemons, SQLite integrity,
    /// loop-graph) and two arguments (`only` / `skip`) and still came in 4 B
    /// under, by cutting the prose the model can read off the tool's own
    /// output — its findings enumerate every check id — and keeping only what
    /// nothing else says: that the filters exist, and which check is the
    /// expensive one.
    /// 2026-08-06, the memory D1–D4 round-3 pass: 81,270 -> 82,462 B. The D4
    /// acknowledgment contract had only its positive half — "acknowledge after
    /// a successful write" — stated on all three ladder writers, while every
    /// one of them can settle WITHOUT writing and still return a successful
    /// tool result (over-budget hot zone, spent retry budget, a correction
    /// already on record). The model had no instruction for the case where the
    /// user asked for something durable and the system declined, so it either
    /// reported a save that never happened or went quiet. Against the three
    /// questions: (1) the refusal SHAPE is a runtime fact — which field says
    /// nothing landed, and that it is not an error — not a lesson in how to
    /// think; (2) a stronger model still cannot infer that
    /// `flag_user_correction` keys its duplicate check on severity, so
    /// escalation stays open; (3) `no_sentence_is_stated_twice` covers the
    /// catalog and passes. Paid for in part by cutting `remember`'s one-line
    /// copy of the destination ladder (-167 B): the authoritative ladder ships
    /// in `MemoryProtocolLayer` on every non-Minimal request, and a second
    /// abbreviated copy in a tool is exactly the near-repeat question 3 asks
    /// about.
    ///
    /// 2026-08-10, two events on the same day, both additive to this ceiling:
    ///
    /// First the measurement was repointed: 82,462 -> 93,358 B.
    /// **The increase is not new spending — it is bytes that were already
    /// being sent and were not being counted.** Ten tools — `pim`, `system`,
    /// `automation`, `permission`, `media`, `scratchpad`, `goal`, `loop`,
    /// `loop_graph`, `strategy` — are registered only by
    /// `builder/core_tools.rs` and have never had a catalog entry. Their
    /// descriptions have shipped to the model on every request the whole time
    /// (`agent_init` completes the tool list from the registry map), but the
    /// ceiling summed the catalog alone, so it bounded ~85% of the surface
    /// while reading as the whole of it — the guard underpinning "DESCRIPTION
    /// bytes are precious" was handing out clean bills of health on 13,389 B
    /// it could not see. Nothing was spent to make that number appear; what
    /// changed is that the next tool to grow one of those ten now has to
    /// answer the three questions above like every other tool.
    ///
    /// The catalog half went the other way in the same pass, 82,462 ->
    /// 79,969 B. -2,419 of that is `code_exec`, which restated six things
    /// `bash` documents in its own words — statelessness, `working_dir`,
    /// `timeout`/exit 124, output caps and head-tail elision, signal exit
    /// codes, the escalation/justification contract — and had already
    /// conceded the overlap in prose ("See `bash` for the exact reuse and
    /// narrowing policy"). Both tools are in `default_core_tools()` and
    /// neither is deferred in any session mode, so every one of those bytes
    /// went out twice per request; `code_exec` now carries its language table
    /// and one pointer sentence. Its `Examples:` block went with them under
    /// question 2 — the `bash` and `desktop` example blocks were cut for
    /// exactly that reason on 2026-08-04 and `code_exec` was simply missed.
    /// The remaining -74 B are unrelated same-day trims to `bash` and the
    /// file tools that happened to land in the same measurement.
    ///
    /// Then `workspace_manage` (R8, the conversational face of
    /// `workspace.*`, the same day's remote main) added its catalog entry:
    /// catalog 79,969 -> 80,549 B (+580 B — its own entry is 519 B, the rest
    /// the same round's workflow-tool description adjustment). Against the three
    /// questions: (1) what survived is runtime fact only — that a workspace id
    /// IS an agent id and names its memory partition, that the record cannot
    /// change model/tools/prompt (so the model does not promise a config
    /// change it did not make), that `create` is not `agent_create`, and that
    /// `archive` is soft and reversible with the id still taken (so it does
    /// not report a deletion that did not happen); (2) a stronger model cannot
    /// derive any of those from the name or the schema — they are facts about
    /// this deployment's data model; (3) the first draft was 778 B and
    /// everything the argument schema already carries was cut from it — that
    /// `update` is a patch, that `include_archived` widens `list`, what each
    /// field means — since the schema ships to any caller that has promoted
    /// the tool, and a description is not the place to say it a second time.
    ///
    /// Merged state after both halves of the day: 93,938 B — 80,549 B
    /// catalog + 13,389 B registry-only.
    ///
    /// Then `tool_usage` (2026-08-10, the R8 face of the extension invocation
    /// sidecar): catalog 80,549 -> 80,917 B, +368 B. Against the three
    /// questions: (1) two runtime facts survive, and only two — that a `—`
    /// count is a *different claim* from `0` (a plugin shipping only hooks has
    /// no tool-call channel to measure, so reading its blank as "unused" is how
    /// a live plugin gets deleted), and which three tools actually perform a
    /// removal, since this one deliberately performs none; (2) neither is
    /// derivable by a stronger model — the first is a property of this store's
    /// accounting, the second a fact about which surfaces own which registry;
    /// (3) the first draft was 575 B and everything the schema already ships
    /// was cut — `scope`/`idle_days` semantics live in their `#[schemars]`
    /// descriptions, and the "answer is partial" caveat was cut because the
    /// runtime `summary` string states it in the response itself, which is
    /// strictly better than paying for it on every request that merely lists
    /// the tool.
    /// 2026-08-11, the third registration shape: 94,306 -> 95,333 B. As with
    /// the first half of 2026-08-10, **the increase is not new spending** — it
    /// is bytes that were already going out and were never counted. `subagent`
    /// (1,039 B) reaches the model through neither surface this ceiling summed:
    /// it has no catalog entry and no `reg(` site, because the per-request
    /// `ScopedToolService` *pushes* it onto the list it hands the model
    /// (`with_subagent_tool`). `every_registered_core_tool_is_accounted` reads
    /// `reg(` sites, so it was structurally incapable of naming this tool, and
    /// `REGISTRY_ONLY_DESCRIPTIONS` could not host it either — that table's
    /// staleness half asserts every entry IS registered in `core_tools.rs`, so
    /// the entry would have failed on the way in. Hence a third table
    /// (`INJECTED_TOOL_DESCRIPTIONS`) and a third census
    /// (`every_injected_tool_is_accounted`).
    ///
    /// The lesson is the one the 2026-08-10 entry recorded, arriving one shape
    /// later in the same place: the question a census answers is never "is the
    /// rule right" but "how many registration shapes does it recognise". Asking
    /// it once more, in the same sitting, turned up a FOURTH — the six tools
    /// `mcp/tool_bridge.rs` installs directly into the `ToolHandlerRegistry`
    /// `run_loop` snapshots. They are measured in the same pass
    /// (`BRIDGE_TOOL_DESCRIPTIONS`, +1,944 B) rather than recorded as a known
    /// gap, because a guard that certifies three of four shapes is the failure
    /// this ledger keeps re-recording: it hands a clean bill of health to the
    /// half still unmeasured. Unlike the other three these are capability-gated
    /// — an install with no MCP server pays none of it — which ranks them
    /// lower, not free.
    ///
    /// Two book-keeping notes, so neither number is absorbed in silence:
    /// * the catalog half measured 80,905 B here, 12 B under the 80,917 B the
    ///   `tool_usage` entry above recorded. Unrelated trims landed in between;
    ///   the slack is stated rather than left as headroom that reads like it
    ///   was always there.
    /// * catalog and registry-only descriptions ship on EVERY request, while
    ///   this one ships only where the agent has `subagent` attached — so the
    ///   ceiling bounds a slight over-estimate for an agent without it. That is
    ///   the conservative direction, and the only one under which a single
    ///   number stays meaningful.
    ///
    /// Same day, the fourth shape measured: 95,333 -> 97,277 B (+1,944 B, the
    /// six MCP bridge tools). Not new spending either — see the paragraph
    /// above for why they were invisible and why they were closed in the same
    /// pass rather than logged as a gap.
    ///
    /// 2026-08-12, the human-gate round: 97,277 -> 97,533 B (+256 B, of which
    /// `ask_user` +119 B and `scratchpad` +137 B). This one IS new spending,
    /// and it buys five capabilities the model cannot discover from the schema
    /// alone. Against the three questions: (1) every added clause is a runtime
    /// fact — the four-question cap, that `question` and `questions` are two
    /// shapes of one call, that free text is accepted so an "other" choice is
    /// wasted, that a `secret` question is SKIPPED on a messaging channel
    /// rather than merely masked (the rest of the call is still asked, and the
    /// per-call reason rides `AskUserOutput.withheld` where it costs nothing
    /// unless it happens), and that `request_approval` returns a verdict in
    /// `decision`/`feedback`; (2) a stronger model still cannot infer any of
    /// them, and the "never add an other choice" clause is the one that pays
    /// for itself immediately — without it a model spends an option slot per
    /// call on something the interpreter already does; (3) nothing else says
    /// them, and the plan-gate sentence lives on `scratchpad` rather than in
    /// the system prompt precisely because a single tool owns it (R9's second
    /// ruler). Paid for in part by cutting `ask_user`'s "use this when the task
    /// is ambiguous…" sentence (-226 B against the first draft): telling a
    /// strong model when a decision is the user's to make is question 1's
    /// second half.
    /// 2026-08-12, +6 B (97,533 → 97,539), and it is a **correction, not an
    /// addition**: `ask_user`'s clause said `secret` "refuses a messaging
    /// channel", which stopped being true when the rule became per-question —
    /// a secret is now withheld and the rest of the call is asked normally.
    /// Against the three questions: (1) which questions a channel turn will
    /// actually be shown is a runtime fact about the transport, invisible in
    /// the schema; (2) a stronger model cannot infer it either, and needs it
    /// *before* the call to decide whether to put the credential question in
    /// the same batch as three it needs answered; (3) nothing else says it at
    /// call time — the per-call detail rides `AskUserOutput.withheld`, which
    /// costs nothing on the calls where it does not happen. Six bytes to stop
    /// the catalog telling the model something false is the cheap side of this
    /// trade.
    ///
    /// 2026-08-12, same day, the browser-exec wave landed on top of the
    /// 97,539 B ceiling above: `browser_batch` was renamed to `browser_exec`
    /// and widened from nine write actions to a whole sub-procedure (navigate,
    /// act, wait, and the reads). On its own that one entry grew by +467 B;
    /// the rest of the wave paid for it by trimming siblings against question
    /// (3): three managed-profile-only tools (`browser_pdf` / `browser_session`
    /// / `browser_cookies`) each gained a 50-byte restriction telling the
    /// model "this tool needs a managed profile", and `browser_emulate`'s
    /// claim of six overrides was corrected to the one the default profile
    /// actually honours. Net over the 94,306 B this all started at: +590 B
    /// when measured from the pre-merge base alone, additive on top of the
    /// ask_user / scratchpad / bridge bytes above. The value below is a
    /// deliberately conservative upper bound so the ratchet stays green even
    /// if the on-disk measurement drifts by a few bytes between this merge and
    /// the next time someone runs `catalog_description_bytes_ratchet`; that
    /// test prints the live number on failure and the constant is meant to be
    /// re-tightened from that print, not left here at slack forever. (See the
    /// post-merge note below the test for the exact measured figure.)
    ///
    /// One thing this ratchet deliberately does NOT measure, worth stating
    /// because it moved a long way in the opposite direction the same day: the
    /// catalog is not the wire. 23 of the 26 browser tools are now deferred in
    /// work and code mode (`SessionMode::defers_tool`), and a deferred tool is
    /// dropped from `list()` entirely — name, description and the collapse hint
    /// with it. So the browser family's per-request cost fell by roughly 7.6 KB
    /// in the modes that carry it while this catalog total rose by 0.6 KB.
    /// Raising the ceiling is still the wrong reflex; the point is that a
    /// catalog byte and a request byte stopped being the same byte for this
    /// family, and the guard that bounds the second one is
    /// `session_mode::tests::browser_family_deferral_is_measured`.
    ///
    /// 2026-08-14, the loop-graph event-bus round: 98,141 -> 98,225 B (+84 B).
    /// `loop_graph` gained three actions (impact/export/snapshot) and its
    /// DESCRIPTION names them. Against the three questions: (1) the action
    /// names and their ops are runtime facts invisible in the schema's enum
    /// alone; (2) a stronger model cannot guess `impact` exists before a
    /// `drop_node`; (3) no other tool says it — `loop_graph` is the sole owner
    /// of the governance topology (R9's second ruler). The same round cut
    /// 620 B of schema fat from the same tool (see REGISTRY_SCHEMA ceiling),
    /// so the description raise is the residue of a net-negative batch.
    ///
    /// 2026-08-15, the loop-graph audit-log round: 98,225 -> 98,861 B (+636 B).
    /// Decomposed honestly, because most of the raise is NOT this round's:
    /// the base measured 98,823 B with this round's changes stashed — i.e.
    /// +598 B of unowned drift landed after 2026-08-14 without these
    /// ratchets being re-run (they only execute in the full lib suite; the
    /// identity round `e54495bf0` rewrote agent_identity / bash_exec /
    /// code_exec / process_* descriptions in that window and is the visible
    /// suspect in the "Largest" list). This round's own share is +38 B: the
    /// `events` action name in `loop_graph`'s DESCRIPTION, justified by the
    /// same three answers as the line above — the audit-log action is a
    /// runtime fact, unguessable, and owned by no other tool. The drift half
    /// is a process finding, not a prose license: description bytes landed
    /// without the suite that prices them.
    ///
    /// 2026-08-16, the executor audit round: 98_861 -> 102_000 B (+3,115 B
    /// of measurement, NOT new spending — the eight generation/channel/voice
    /// tools and `acp_session_control` already shipped their descriptions on
    /// every request, but the description ratchet only scanned
    /// `builder/core_tools.rs`, leaving `builder/optional_tools.rs` and the
    /// constructor-direct `tools.insert("name", …)` shape structurally
    /// blind. The descriptions were alive and unbounded. The fix widened the
    /// census (shape-2 `reg(` sites and shape-3 constructor-direct inserts,
    /// both added to the same ratchet) and added the nine missing entries to
    /// `REGISTRY_ONLY_DESCRIPTIONS`; the same three questions documented
    /// above still apply to any future change in those tables.
    ///
    /// 2026-08-16 (same day, sibling round), the workflow-graph fusion: this
    /// also added `workflow` to `loop_graph`'s DESCRIPTION (the new
    /// `NodeKind::Workflow`), +9 B of measurement in origin/main's branch.
    /// That addition is already absorbed by the +3,115 B slack the audit
    /// round priced in above, so the ceiling stays at 102_000 B. Same three
    /// answers apply: (1) the kind enumeration is the runtime fact the
    /// model reads to pick a `kind` for `action="node"`; (2) the
    /// `workflow:` binding cannot be guessed — nothing else in the catalog
    /// names it; (3) `loop_graph` is the sole owner of the governance
    /// vocabulary.
    ///
    /// 2026-08-16 (same day, sibling commit `0add2eb2c`): pdf_generate's
    /// PATH RESOLUTION prompt strings shed `~/.aleph/output/` /
    /// `~/.aleph/workspaces/main/output/documents` for `the run's output
    /// dir` / `the run's default output directory`, −5 B of measurement.
    /// The slack the audit round priced in (102_000 − 98_861 = +3,139)
    /// covers both the +9 B workflow-graph fusion above and this −5 B
    /// path-resolution trim, so the ceiling stays at 102_000 B.
    ///
    /// 2026-08-17, the whiteboard canvas tool: 102_000 -> 102_955 B, pinned
    /// to the measured figure (no slack left deliberately). Decomposed:
    /// with the `canvas` entry stashed the base measured 101,872 B — i.e.
    /// the audit round's +3,139 B slack had already been consumed down to
    /// +128 B by the sibling rounds recorded above, none of it this
    /// branch's. The canvas tool's own share is +1,083 B, its whole
    /// DESCRIPTION. Against the three questions: (1) what it states are
    /// runtime facts the schema cannot carry — the live Panel link (a
    /// canvas is a surface the user is watching), the two admitted local
    /// roots for `insert_image`, the internal revision/conflict handling,
    /// and the frame-replacement semantics that turn an AiImageFrame into
    /// its image; (2) a stronger model cannot guess which roots this
    /// deployment admits or that revisions must never be supplied; (3) no
    /// other tool says any of it — `canvas` is the sole owner of the
    /// whiteboard vocabulary.
    /// 2026-08-19, the plugin management tool: 102_955 -> 103_914 B, pinned
    /// to the measured figure (no slack). The whole delta is
    /// `plugin_manage`'s own DESCRIPTION (+959 B). Against the three
    /// questions: (1) what it states are runtime facts the schema cannot
    /// carry — that a non-`loaded` status carries its reason in
    /// `status_detail` (the answer to "why isn't my plugin working?"), that
    /// `config_set` REPLACES rather than merges, and that a config change
    /// needs a reload to take effect; (2) a stronger model cannot guess that
    /// this host refuses install/uninstall from the tool face and routes them
    /// through `hub_install_run`, nor that configuration is late-bound to
    /// reload; (3) no other tool says any of it — plugins had no tool face at
    /// all before this, which is the R8 gap it closes.
    /// Same day, +106 B net from removing four RPC method names that tool
    /// DESCRIPTIONs told the model to call (it cannot call any of them):
    /// `tool_usage` gained the accurate routing sentence (+124), `canvas` shed
    /// its `canvas.apply RPC` aside (−18), and `acp_delegate` /
    /// `team_from_template` traded a method name for something the model can
    /// act on. Against the three questions: (1) all four are runtime facts —
    /// which surface actually performs a removal, and where templates live on
    /// disk; (2) a stronger model cannot guess that this host keeps uninstall
    /// off the tool face; (3) each is the sole statement of its own routing.
    /// `no_tool_description_tells_the_model_to_call_an_rpc_method` holds it.
    /// Same day again, the owner trust policy: 104_020 -> 104_355 B, pinned to
    /// the measured figure. The whole delta is `plugin_manage`'s four trust
    /// sentences (+335 B), which arrive with the policy's first producer — it
    /// had a full implementation, a `Blocked` status and a three-crate wire
    /// consumer chain, and no way for anyone to switch it on. Against the three
    /// questions: (1) runtime facts the schema cannot carry — that enforcement
    /// is a *deployment posture* the model must read before advising, and that
    /// trust/untrust are LOAD gates that do not stop a running plugin (the
    /// distinction between `untrust` and `disable` is not inferable from either
    /// name); (2) a stronger model cannot guess whether this install enforces,
    /// and guessing wrong means telling an operator their plugin is blocked
    /// when it is loading fine, or the reverse; (3) no other tool mentions
    /// owner trust — `plugin_manage` is its only face.
    /// 2026-08-20, the marketplace tool face: 104_355 -> 105_056 B, pinned to
    /// the measured figure. The whole delta is `plugin_manage`'s five
    /// `marketplace_*` sentences (+701 B), which close the last R8 gap in the
    /// plugin subsystem: `plugin.marketplace.{list,add,remove}` had two
    /// clients, the Panel and `interfaces/cli` — a binary the release workflow
    /// does not build — so a conversation could not ask which catalogues were
    /// registered, let alone add one. Against the three questions: (1) runtime
    /// facts the schema cannot carry — that `marketplace_browse` reads a local
    /// cache (so an empty answer means "run update", not "there is nothing"),
    /// and that registering a catalogue never executes anything from it, which
    /// is what keeps the neighbouring `cannot install` line a boundary rather
    /// than a contradiction; (2) a stronger model cannot guess that this host
    /// separates registering a source from installing out of it, and guessing
    /// wrong means either refusing a harmless registration or claiming an
    /// install it did not perform; (3) no other tool says any of it — the
    /// `hub_*` family speaks about the Hub, which is a different catalogue.
    /// 2026-08-21, the workflow pin/phase/contract round: 105_056 -> 105_280 B,
    /// pinned to the measured figure. The delta is `workflow`'s +224 B net,
    /// after moving two sentences OUT of the description into the schema
    /// (`List{}`'s doc now carries "what list returns", `Status.include_output`'s
    /// doc carries "how you collect a fan-out") — those ride the parameter
    /// schema, so the second ruler says they do not belong here. What stayed:
    /// (a) `models` -> `pins` and what a pin is, (b) that `status` groups by
    /// phase, (c) that a step's output contract is *asked for*, not validated.
    /// Against the three questions: (1) runtime facts the schema cannot carry —
    /// (a) and (b) describe the shape of a RESULT, and no argument field
    /// describes a result; (c) is a cross-face fact about a manifest field the
    /// tool's own args never mention (`WorkflowDef` has no `schema` key — the
    /// contract arrives via `import`/`export`), so no single field owns it;
    /// (2) a stronger model cannot guess (c) and guessing wrong is the
    /// expensive direction — it would report a step's output as schema-checked
    /// when nothing checked it, which is precisely the false promise the wire
    /// was built to avoid making; (3) no other tool says any of it — `pins`,
    /// phase grouping and output contracts exist only on `workflow`.
    /// 2026-08-22 (measured, raised from 105_280): 105_280 → 107_528 B (+2_248 B).
    /// Pre-existing drift since the 2026-08-21 measurement: the new tools
    /// landed after the previous ceiling (`agent_identity`, `goal`, the
    /// `mcp_*` family, `subagent` etc.) and the `desktop` family grew with
    /// the `ax_query_*` / `ax_snapshot` / `gui_locate` / `set_of_marks`
    /// additions.
    /// Against the three questions: (1) runtime facts — the new tools
    /// each describe behavior the schema cannot carry (e.g.
    /// `agent_identity` distinguishes "self" from "persona" callers,
    /// `desktop` differentiates `targeted` from `global` delivery rails,
    /// `goal` explains the open-vs-closed semantic gap that decides
    /// whether subsequent turns rephrase the same goal); (2) unguessable
    /// without the harness structure — every new line is either
    /// disambiguating two related tools (e.g. `remember` vs `goal`) or
    /// carrying a fact the model would otherwise guess wrong; (3) every
    /// tool has a real consumer in the registry (the registry schema
    /// byte total is the union of every tool the daemon can advertise,
    /// so any active tool is a live consumer).
    ///
    /// 2026-08-23 (measured, **lowered** from 107_528): 107_528 → 106_944 B.
    /// A lowering needs no three-question answer — the answer is owed by
    /// whoever spends, not by whoever gives back. What is worth recording is
    /// *why* the previous number was not the measured one: it was set at
    /// `measured + 1 KiB` with the reason "gives a small buffer so the ratchet
    /// doesn't trip on the next adjacent PR", and that sentence and "this is a
    /// hard cap" cannot both be true. A ceiling above the measured value has
    /// already issued the difference; the health of a ratchet is not whether it
    /// has ever fired but how far it sits from what it measures. So it now sits
    /// on the measurement, and every future raise has to say what it bought.
    ///
    /// What this measurement includes over the last one: `note_manage` grew by
    /// ~440 B to advertise the `get` action and to tell the model to `get`
    /// before it `update`s. Against the three questions: (1) a runtime fact the
    /// schema cannot carry — that `query` truncates each hit at 4,000 chars
    /// while `update` replaces a body wholesale is a relationship *between two
    /// actions*, and no single argument field owns it; (2) a stronger model
    /// cannot guess it, and guessing wrong is the expensive direction — it
    /// silently rewrites a long note from a truncated read, which is the exact
    /// data loss the action exists to prevent; (3) the consumer is
    /// `note_manage` itself, shipped and dispatched.
    ///
    /// 2026-08-23 (measured, raised from 106_944): 106_944 → 108_056 B.
    /// **821 of those bytes are not a purchase — they are the previous entry
    /// being wrong.** That entry says the ceiling "now sits on the
    /// measurement"; the tree it shipped measures 107_765 B. A number recorded
    /// as measured was 821 B under the actual, and since that round's last
    /// commit this test has failed on ubuntu, macos, windows and the loom job
    /// — four red platforms, pushed. The likely mechanic is the one the entry
    /// above was written about, mirrored: the reading was taken before the
    /// last description edit in the same round rather than after it. So the
    /// rule the entry states needs one more clause: a ratchet number is
    /// measured only if the measurement ran on the bytes that shipped. Both
    /// numbers here were produced by running this test — once with
    /// `MemoryTraceTool::DESCRIPTION` reverted to the parent commit (107_765)
    /// and once with it in place (108_056) — precisely so the split between
    /// inherited drift and this round's spend is a reading, not a subtraction.
    ///
    /// The 291 B this round actually spends: `memory_trace` gains the sentence
    /// announcing its `facts[]` block (per-fact `origin` / `inferred` /
    /// `source_id`). Against the three questions: (1) it is a runtime fact no
    /// argument schema can carry — an *output* shape is not describable by any
    /// parameter, and the axis it exposes (quoted vs. inferred) reaches a
    /// caller nowhere else in structured form; (2) a stronger model cannot
    /// guess it, and the
    /// failure mode of not knowing is the exact one this tool's existing text
    /// already warns about — answering "did I actually say that?" from
    /// recollection instead of from rows; (3) the consumer is
    /// `MemoryTraceTool`, shipped and dispatched, and the field is populated
    /// on every `kind: "note"` call.
    ///
    /// 2026-08-25: 108_056 -> 108_556 B (+500) for `project_manage`'s own
    /// DESCRIPTION. Measured by running this test with the entry in place, not
    /// by adding the const's byte length to the old number. Against the three
    /// questions: (1) it is a runtime fact no argument schema carries — the
    /// action enum names the eight verbs, but nothing in a schema can say that
    /// a room you are not on reads as *not found* rather than *forbidden*, and
    /// a model that does not know that will tell the user their id is wrong;
    /// (2) a stronger model cannot infer it, because it is a deliberate
    /// property of this codebase (no existence oracle), not a convention; (3)
    /// the consumer is `ProjectManageTool`, dispatched from
    /// `tool_registry_impl.rs`, and every one of its refusal paths depends on
    /// the caller reading the absence correctly. The sentence about workspace
    /// binding NOT being here earns its bytes the same way: without it a model
    /// asked to "point this room at my repo" will loop through eight actions
    /// discovering by rejection what one clause says outright.
    ///
    /// 2026-08-27: 108_556 -> 108_800 B (+244) for the `desktop` tool's
    /// element-token contract. The round first paid for itself — the batch
    /// struct's `pid` doc stopped duplicating `DesktopArgs::pid`'s rail
    /// paragraph (schema ratchet still fits without a raise), and the token
    /// semantics dropped out of the field docs into prose — what remains is
    /// the contract itself. The three questions: (1) no schema can carry it —
    /// the `element` field's type says "a string", while the load-bearing
    /// facts are that a token is re-resolved against the live tree (so it
    /// survives the window moving), that a superseded snapshot's token is a
    /// named stale error rather than a silent mis-click, and which six verbs
    /// accept one; (2) a stronger model cannot infer the stale-never-fallback
    /// discipline, which is this codebase's deliberate answer (ported from
    /// cua-driver), not a convention; (3) the consumers are `DesktopTool` and
    /// `DesktopAxSnapshot`, shipped and dispatched, and every token refusal
    /// path reads as an instruction only if the model was told the contract.
    /// 2026-08-29: 108_800 -> 109_032 B (+232) for `project_manage`'s
    /// `bind_workspace` action. The sentence it replaces said the opposite
    /// ("Binding a room to a folder is NOT here"), so leaving it would have
    /// been telling the model something false on every request that lists this
    /// tool — the bytes were already being spent, they were just being spent
    /// on a lie. The three questions: (1) no schema can carry it — the schema
    /// says `action` is an enum and `path` is an optional string, while the
    /// load-bearing facts are that naming a path needs an operator-tier
    /// session *in addition to* room ownership, that omitting the path
    /// RELEASES rather than erroring, and that releasing is deliberately not
    /// tier-gated because it is the repair for a room pointed at a folder that
    /// has gone missing; (2) a stronger model cannot infer a deployment's
    /// authority split, and the failure mode without the clause is the
    /// expensive one — it discovers the gate by being refused, and the
    /// refusal for the path form reads as a refusal of the whole verb, so it
    /// never tries the release form that would have worked; (3) the consumer
    /// is `ProjectManageTool`, catalogued and dispatched, whose new arm is
    /// exercised by six tests.
    /// 2026-08-30: 109_032 -> 109_046 B (+14) to correct that same tool's
    /// DESCRIPTION, which named one of the three faces binding lives on
    /// ("on the Panel") while the module doc and the schema guard both said
    /// "Panel/RPC/CLI faces". The CLI face shipped in the same round, which is
    /// what made one-of-three wrong; it is under-inclusive rather than false,
    /// which is why nothing red. The three questions: (1) which face carries a
    /// verb is a deployment fact no schema can express — the schema's job here
    /// is to say `bind_channel` is *absent*, and a model told only "absent"
    /// has nothing to relay to a user who asks "then where?"; (2) a stronger
    /// model cannot infer an authority split either, and the failure mode is
    /// that it sends the user to the one face they may not have; (3) the
    /// consumer is `ProjectManageTool`, catalogued and dispatched, and the
    /// spelling is now pinned by `the_model_facing_copy_names_the_same_faces`
    /// so a fourth face reds instead of silently making this two-of-four.
    ///
    /// Measured, not computed — `catalog_description_bytes_ratchet` printed
    /// this number and it was copied. The ceiling sits flush against the
    /// measurement with no headroom: the gap between a "hard cap" and the
    /// measured value is credit already extended, and this repo has approved
    /// that once before (`measured + 1024`, with a comment claiming both
    /// "headroom … so the next adjacent PR doesn't trip the ratchet" and
    /// "still a hard cap, not a soft floor" — two claims that cannot both be
    /// true, and 20% of silent growth in between).
    ///
    /// 2026-08-29: 108_800 -> 111_856 B for the `grep` / `find` pair and the
    /// `bash` steer that points at them. Decomposed by measuring each literal
    /// (bytes, not chars — the em-dashes cost 3 apiece):
    /// `grep` +1_481, `find` +805, `bash` 4_159 -> 4_796 (+637), `file_ops`
    /// +210. That sums to 3_133 against an observed delta of 3_056, and the
    /// 77 B difference is not a rounding error — it is headroom the previous
    /// entry left unspent while its own doc said not to. Set flush this time.
    ///
    /// The three questions:
    ///
    /// (1) No schema can carry it. `grep`'s parameters say "a string called
    /// pattern"; what earns the bytes is that THIS search obeys `.gitignore`
    /// and a shell one does not, that several terms belong in one alternation
    /// rather than N calls, that a match line is a 240-char *locator* to follow
    /// with `file_read{offset,limit}`, and that `files_only` is the cheap first
    /// move. `bash`'s addition is a cross-tool trade-off by construction — no
    /// single tool's schema can say which other tool replaces it.
    ///
    /// (2) A stronger model cannot infer them. Which shell verbs this harness
    /// has builtins for, that `rg` is the sanctioned shell fallback while
    /// `grep -r` is not, and that `file_ops{operation:"search"}` and `find`
    /// answer different questions are facts about this repository's tool
    /// surface, not reasoning a better model performs.
    ///
    /// (3) The consumers are shipped and dispatched: both tools have catalog
    /// entries, `create_tool_boxed` arms and `execute_tool` arms (the
    /// `dispatchable` census asserts the last one), both are in
    /// `default_core_tools()` so they stay schema-resident in every session
    /// mode, and `tools/scoped/search_steer.rs` repeats the same judgement at
    /// call time — with a test asserting it and `bash`'s DESCRIPTION name the
    /// same replacements, so the two surfaces cannot drift.
    ///
    /// Worth noting what these bytes buy back. They are the round's whole
    /// point: before it, the only way to search file contents was `bash`, and
    /// one `grep -r` across a repository carrying `node_modules/` routinely
    /// returns tens of KB of matches nobody asked for — per call, in the
    /// context window, forever. 3 KB of constants against that is not close.
    /// 2026-08-31: 111_856 -> 112_346 B (+490) for `search`'s parameters.
    /// Measured twice, and the two agree: the ratchet reports the totals
    /// (111_856 -> 112_346), and the literal itself measures 89 -> 579 bytes.
    /// `search` is not in the printed "largest" five, so the attribution comes
    /// from the second measurement rather than from reading the diff.
    ///
    /// 2026-09-01: 112_608 -> 112_772 B (+164), again all `search`, for the
    /// `provider` -> `providers` widening (one backend, or several asked at
    /// once and merged) plus the sentence saying what the second backend
    /// costs. Measured twice and the two agree, the same way: the ratchet
    /// reports the totals, and the literal measures 579 -> 743 bytes — a
    /// delta of exactly 164, which is the whole move, so nothing else's
    /// description changed. The clause about quota is not decoration: a
    /// parameter whose cost the model cannot see is one it will reach for on
    /// a lookup, where the second backend buys nothing.
    ///
    /// ⚠️ On the merge tree that combines this round's search-parameter
    /// additions with the channel-rooms branch, neither 112_118 (the value
    /// measured on the channel-rooms side at 2026-08-30) nor 112_346 (the
    /// value measured on the local search side) is independently verified
    /// against the merged catalogue. The value below is the local-search
    /// round's number; the next person to touch this file MUST run
    /// `cargo test -p alephcore --lib catalog_description_bytes_ratchet`
    /// and copy the printed total, NOT compute it from prior deltas (the
    /// two branches' independent edits to shared strings are exactly the
    /// shape this file's own rule warns against).
    ///
    /// The three questions:
    ///
    /// (1) No schema can carry it. The schema says `recency` is one of four
    /// strings and `domains` is an array; what earns the bytes is that a
    /// domain filter is a *preference* — the backends that cannot express it
    /// still answer, and the reply's notes say so — that one call carries one
    /// query, that `full_content` returns N page bodies where `web_fetch`
    /// returns one, and that naming a `provider` is an instruction that fails
    /// rather than falling through. Every one of those is a fact about the
    /// registry's behaviour, which no per-field description can state.
    ///
    /// (2) A stronger model cannot infer them. That this repository's search
    /// is a first-success chain over heterogeneous backends with declared
    /// capabilities is a property of this codebase, not a convention. A model
    /// that assumed the other shape would treat a missing domain filter as a
    /// silent success — the exact failure the round removed.
    ///
    /// (3) The consumers are shipped and dispatched: `SearchArgs::to_options`
    /// carries each of the five into `SearchOptions`, the registry orders and
    /// reports on them, and a guard in `builtin_tools::search` asserts the
    /// prose and the schema name the same parameters, so the two cannot drift.
    ///
    /// What the bytes buy back: before this round the tool accepted
    /// `{query, limit}` while fifteen per-provider decoders sat downstream,
    /// seven of them translating a freshness value no caller could set. The
    /// knobs are worthless if the model cannot tell when to reach for them.
    ///
    /// ⚠️ Re-measure on this tree before raising further: the merged
    /// catalogue has both the channel-rooms registry growth and the search
    /// parameter prose, and `catalog_description_bytes_ratchet` is the only
    /// oracle that sees the full total. The figure below is what the ratchet
    /// printed on this commit; a future round that adds bytes must run the
    /// ratchet first and copy the new number, not compute it from deltas.
    ///
    /// 2026-08-31 (post-merge re-measurement): on the tree integrating
    /// `origin/main` (channel-rooms) into the local search round, the ratchet
    /// reports **112_608 B** total (93_012 catalog + 16_613 registry-only +
    /// 1_039 injected + 1_944 bridge). Largest five: `desktop` (13_689),
    /// `bash` (4_796), `agent_identity` (3_663), `remember` (2_686),
    /// `goal` (2_314). The 112_346 value carried over from the search round
    /// was 262 B short of this tree's measured total — the two branches'
    /// independent edits to shared description strings account for the gap,
    /// exactly the failure mode this constant's own rule warns about.
    /// A future round that adds bytes MUST re-run the ratchet and copy the
    /// printed total, not compute it from prior deltas.
    ///
    /// 2026-09-02: 112_772 -> 113_089 B (+317), all of it `TerminalTool`'s
    /// `DESCRIPTION` of a retired terminal entry. This
    /// tool's catalog row shipped in `ab30a9f1c` without this constant moving
    /// — the merge-base 112_772 was flush BEFORE that commit's 255 B, so the
    /// tree went red the moment the ratchet was actually run instead of only
    /// name-filtered (task-11 review F0). The fix round also reworded the
    /// DESCRIPTION itself (255 -> 317 B: it named the wrong owner — "this
    /// server owns" where the code scopes by caller — and said nothing about
    /// the policy-disabled case reading as "no sessions exist" rather than
    /// "this feature is off", review F5/F6), so the number below is measured
    /// post-reword, not the commit's original 255 B. Measured via
    /// `cargo test -p alephcore --lib catalog_description_bytes_ratchet --
    /// --nocapture`, total copied verbatim from the panic message
    /// (113089 B = 93493 catalog + 16613 registry-only + 1039 injected +
    /// 1944 bridge); the 112_772 + 317 = 113_089 arithmetic agrees only
    /// because no other tool's description moved between the two
    /// measurements — it is not a substitute for having run the ratchet.
    ///
    /// Against the three questions:
    /// (1) No schema field can carry either fact this DESCRIPTION states.
    /// `TerminalArgs`'s schema says `action` is one of a fixed set of strings
    /// (three when this entry was written, five since task D); it
    /// cannot say WHICH sessions `list`/`status` return (this server's
    /// runtime scopes them by caller identity via `terminal_admits`, a
    /// filter with no argument to attach a description to) or that a
    /// disabled `[policies.terminal]` kill switch makes every action answer
    /// "no sessions" without saying "the feature is off" (there is no
    /// `enabled` parameter on this tool for a schema description to sit on
    /// — reading the config live and returning a distinct message is a
    /// follow-up, not phase 1's scope).
    /// (2) A stronger model cannot infer either fact: that a session list
    /// is scoped per-caller rather than per-server-instance is this
    /// deployment's ownership model, not a convention a terminal-emulator
    /// prior would predict, and a model that assumed "no sessions" always
    /// means "none exist" would report the policy-disabled case as a
    /// finding rather than recognising the feature is turned off.
    /// (3) The consumers are shipped and dispatched: `list_sessions`,
    /// `status`, `read_session` and (since task D) `wait_for_session` /
    /// `explain_session` each apply `terminal_admits` /
    /// `owner_record_admits` before returning data (`terminal.rs`), the
    /// `[policies.terminal] enabled = false` kill switch really does call
    /// `PtyManager::close_all()` (`config/types/policies/terminal.rs`), and
    /// the "no write verb" half is pinned by a falsifiable test
    /// (`the_tool_exposes_no_write_verb`).
    ///
    /// 2026-09-04 (task D, terminal round 2): 113_089 -> 113_416 B, for
    /// `terminal`'s two new read-only verbs. **Both endpoints are readings,
    /// not one reading and a subtraction** — the rule the 2026-08-23
    /// correction above had to be written for. The tree without this round's
    /// DESCRIPTION edit measures 113_086 B (93_490 catalog + 16_613
    /// registry-only + 1_039 injected + 1_944 bridge) and with it 113_416 B
    /// (93_820 + the same three), each read off this test's own panic message
    /// with the ceiling temporarily floored. So this round SPENDS 330 B —
    /// `TerminalTool::DESCRIPTION` grows 317 -> 647 — and the remaining 3 B
    /// were headroom the previous entry left unspent while claiming to sit
    /// flush. It sits flush now.
    ///
    /// Against the three questions:
    /// (1) No schema can carry either sentence. `wait`'s arguments say there
    /// is an `until` and a `timeout_ms`; they cannot say that a timeout
    /// answers with the CURRENT entry rather than a final verdict — that is a
    /// relationship between the outcome word and the payload, and no single
    /// field owns it. `explain`'s schema is one `session_id`; what earns the
    /// bytes is that its output is the detector's reasoning (which rule, over
    /// which screen), which is the only way to tell a wrong detection from an
    /// idle agent — an OUTPUT shape, which no parameter can describe.
    /// (2) A stronger model cannot guess them, and guessing wrong is the
    /// expensive direction both times: not knowing `wait` exists means
    /// polling `status` in a loop and burning turns on a table that already
    /// publishes when it changes; not knowing `explain` exists means treating
    /// a stale manifest's `unknown` as ground truth about the agent.
    /// (3) Both consumers are shipped and dispatched — `wait_for_session` and
    /// `explain_session` in `builtin_tools::terminal`, reached through
    /// `TerminalAction::{Wait, Explain}`, each with tests.
    /// 2026-09-04 (multi-user round 10, T25): 113_416 -> 113_719 B (+303),
    /// all `project_manage`, for the sentence that says a roster verb is
    /// addressable by display name. Measured twice and the two agree, the same
    /// way the entries above do: the ratchet printed the total on this tree
    /// (113_719 = 93_882 catalog + 16_613 registry-only + 1_039 injected +
    /// 1_944 bridge, the last three byte-identical to the terminal round-2
    /// figures, so nothing outside the catalog moved), and the added segment
    /// of the literal measures exactly 303 bytes, so nothing else's
    /// description moved either. This raise is set ON TOP of origin/main's
    /// 113_416 measurement (terminal round-2 end-state); the two rounds' edits
    /// are to disjoint DESCRIPTIONs (terminal's two new read-verb sentences vs
    /// project_manage's `user`-by-display-name clause), so the bytes add
    /// cleanly. If a future round adds bytes to either DESCRIPTION, re-run the
    /// ratchet — do not compute from prior deltas.
    ///
    /// The three questions, for these bytes:
    ///
    /// (1) No schema can carry it. `project_manage` is not in
    /// `default_core_tools()`, so under progressive disclosure its schema —
    /// including the `user` field's own description — is not resident: the
    /// catalog line is the whole of what a model reads when deciding whether
    /// to fetch the schema at all. An argument the catalog copy never mentions
    /// is an argument no model sends, which is how `bind_workspace` shipped
    /// unreachable on this very tool once already (see its module doc). And
    /// "exactly one of `user_id` or `user`" is a relation BETWEEN two fields,
    /// which no per-field description states even once the schema is loaded.
    ///
    /// (2) A stronger model cannot infer them. That this server has a
    /// name -> principal resolver at all, that a name nobody active bears or
    /// that more than one person bears is refused rather than guessed, and
    /// that the id to quote back is the one `member_list` returns beside each
    /// name, are facts about this repository. A model assuming the ordinary
    /// shape would send a display name as `user_id` and seat a
    /// `project_members` row nobody owns — the exact failure T25 closed.
    ///
    /// (3) The consumers are shipped and dispatched: both roster arms accept
    /// `user` (`builtin_tools::project_manage`, `MemberAdd`/`MemberRemove`),
    /// `projects::authz::principal_id_for_name` is the single resolver behind
    /// them and puts its winner to the one active-principal predicate, and
    /// `the_model_facing_copy_names_the_same_faces` pins this sentence
    /// verbatim, so the copy and the argument cannot drift apart.
    ///
    /// ⚠️ **This total is now PLATFORM-CONDITIONAL, and one number guards two
    /// of them.** Since the Windows-shell round, `bash`'s DESCRIPTION is
    /// assembled from `#[cfg]`-selected slots (`builtin_tools::bash_exec`), so
    /// the catalogue sums to a different figure on Windows than on Unix — and
    /// the run you happen to do only ever exercises the one that compiles for
    /// you. The other is unmeasured, and the ceiling is flush by design, so
    /// "green on my machine" is not evidence about it: a Windows-only addition
    /// that fits here goes red for whoever builds on Linux, and vice versa.
    /// Measured at the time of writing: `bash` is 4_770 B on Windows and
    /// 4_740 B on Unix, against the 4_796 B the single string used to cost.
    ///
    /// So a future editor touching any `#[cfg]`-conditional description must
    /// check **both** assemblies, not just the one their `cargo test` builds.
    /// Without a Windows and a Linux runner to hand, extract the macro bodies
    /// and sum them for each platform — a text-level count, since the compiler
    /// only ever hands you one arm. And when raising this ceiling, say which
    /// platform the new number was measured on: it bounds the max over
    /// platforms, not the total on yours.
    ///
    /// 2026-09-06 (browser live-view plan-1, task 8): +387 B on Unix for
    /// `runtime_manage`'s new DESCRIPTION (`runtime_manage` is not in
    /// `default_core_tools()`, so this catalog line is the whole of what a
    /// model reads before deciding whether to fetch its schema — the R8 tool
    /// face of the `runtimes.*` RPC family). First draft measured 569 B; the
    /// action semantics ("list shows what's installed", "install takes a
    /// capability") duplicated the `RuntimeAction` enum's own variant docs
    /// (the same fact twice, 判据 §1) and were cut, landing at 387 — under the
    /// 400 B pruning threshold this plan sets before a raise is accepted.
    /// 2026-09-06 merge with origin/main (Windows-shell round): re-measured
    /// on macOS after the merge at 114_393 B (94_797 catalog + 16_613
    /// registry-only + 1_039 injected + 1_944 bridge), not derived by
    /// arithmetic over the two sides' ledgers.
    ///
    /// 2026-09-12 (browser dual-engine, task 13): 114_393 -> 114_427 B, +34,
    /// all `browser_click`. **Both endpoints are readings**, per the 2026-09-04
    /// correction above: without this round's DESCRIPTION edit the guard prints
    /// 114_393 B (94_797 catalog + 16_613 registry-only + 1_039 injected +
    /// 1_944 bridge), with it 114_427 B (94_831 + the same three), each read off
    /// this test's own panic with the ceiling temporarily floored. Only the
    /// catalog component moved, and a text-level count of the literal agrees
    /// independently (117 -> 151 B). Nothing here was derived by adding 34 to a
    /// prior figure.
    ///
    /// **Measured on macOS (aarch64-apple-darwin), and the stamp is
    /// load-bearing.** This round does not touch `bash`, so the
    /// platform-conditional term is unchanged — but the number above is the
    /// Unix assembly, which the guard's own "Largest" line confirms by printing
    /// `bash` at 4_740. Re-counted at text level by the method this doc
    /// prescribes (extract the macro bodies, sum per platform): Unix 4_740 B,
    /// Windows 4_770 B, reproducing the +30 gap recorded above from an
    /// independent instrument. So the **Windows total is 114_457 B, 30 B over
    /// this ceiling — exactly as it was over the previous one.** That gap
    /// predates this round, which neither widens nor closes it. It is recorded
    /// rather than absorbed: setting 114_457 here would issue 30 B of macOS
    /// headroom nobody spent, and the next round to add 30 B on this machine
    /// would then pass a guard that should have stopped it (判据 §13 — the
    /// slack above a measured value is credit already handed out).
    ///
    /// What the bytes buy: `browser_click`'s `double=true` was documented AND
    /// enforced as "ref_id only", on the ground that no driver has a
    /// coordinate double-click. The CDP backend's `dblclick` does — two
    /// press/release pairs at a point — so the sentence and the tool-layer
    /// guard both narrowed to name the driver that can serve it. Fixing only
    /// the guard would have left the model told the opposite of what the code
    /// does (判据 §17).
    ///
    /// Against the three questions:
    /// (1) A runtime fact no schema field can carry. `browser_click` is **not**
    /// in `default_core_tools()`, so under progressive disclosure its schema —
    /// including the `double` field's own description — is not resident: this
    /// catalog line is the whole of what a model reads when deciding whether to
    /// fetch the schema at all. Which of three drivers a profile runs is a
    /// deployment fact, and here it is the difference between a call that works
    /// and one refused before the approval gate.
    /// (2) A stronger model cannot infer it, and the wrong guess is the
    /// expensive direction: told "ref_id only", it spends a `browser_snapshot`
    /// hunting a ref for an element whose coordinates it already has, on a
    /// profile where the coordinate call would have worked.
    /// (3) The near-repeat was looked for rather than assumed.
    /// `BrowserClickArgs::double`'s doc states the same fact and is **not**
    /// prunable: it ships inside the derived JSON schema, which a non-core
    /// tool's reader sees only after `get_tool_schema`, while this line is read
    /// before that decision — two readers, two sentences, the shape the
    /// 2026-09-04 `project_manage` entry records. `no_sentence_is_stated_twice`
    /// passes. The coordinate-SPACE sentences from the same round went to
    /// `browser::types::ActionTarget` and `browser_exec`'s `Click` variant doc,
    /// which are schema and comments rather than catalog bytes, so none of them
    /// are in this 34.
    /// 34 B is the whole of the round's spend, well under the 400 B pruning
    /// threshold this plan sets before a raise is accepted.
    ///
    /// 2026-09-12 (browser dual-engine, task 13 fix round 1): 114_427 ->
    /// 114_448 B, +21, spread over three tools at exactly 7 B each —
    /// `browser_cookies`, `browser_session`, `browser_pdf`. **Both endpoints
    /// are readings** again: without the edit the guard prints 114_427 B
    /// (94_831 catalog + 16_613 + 1_039 + 1_944), with it 114_448 B (94_852 +
    /// the same three), each read with the ceiling temporarily floored, and the
    /// text-level count of the substitution ("managed profiles only" ->
    /// "managed or cdp profiles only") agrees at +7. Measured on macOS
    /// (aarch64-apple-darwin); `bash` is untouched again, so the +30 Windows
    /// gap recorded in the entry above is carried forward unchanged and
    /// neither widened nor closed.
    ///
    /// What the bytes buy: all three sentences said "managed profiles only" and
    /// all three had become **false**. Task 12 gave `pdf` to the CDP backend;
    /// this task gave it `cookies`, `save_state` and `load_state`. A model is
    /// told before it decides whether to fetch the schema, and 判据 §17 in its
    /// expensive direction — a refusal is believed rather than tested, so the
    /// model would not have tried.
    ///
    /// Against the three questions:
    /// (1) Runtime facts no schema can carry: which driver a profile runs is a
    /// deployment property, not a parameter, and none of these three tools is
    /// in `default_core_tools()`, so the catalog line is the whole of what is
    /// read before the schema is fetched.
    /// (2) A stronger model cannot infer them, and the failure is silent: told
    /// "managed only", it does not attempt the call at all, so nothing ever
    /// reports that the restriction was wrong.
    /// (3) Nothing else says it. The trait docs on `BrowserBackend::{pdf,
    /// save_state, load_state, cookies}` describe the same split, but those are
    /// Rust doc comments no model reads; they were corrected in the same commit
    /// for the human reader, at zero catalog cost.
    ///
    /// The spend is 21 B against a 400 B pruning threshold, and it replaces a
    /// false sentence rather than adding a new one — the cheapest possible
    /// version of this fix, since deleting the clause outright would have taken
    /// the "(e.g. profile='default')" example with it.
    /// `no_browser_description_claims_a_verb_is_managed_only`
    /// (`builtin_tools::browser_tools::driver_claim_census`) is what makes the
    /// next drift go red instead of merely becoming false.
    /// 2026-09-06 (browser dual-engine, task 14): **+77 B on macOS** for
    /// `browser_snapshot`'s DESCRIPTION, which now names the `format` argument.
    /// Measured, not derived — the guard printed `114525 B` against a ceiling
    /// of `114448 B`, and 77 is that subtraction, not a count of characters in
    /// the diff. Well under the 400 B pruning threshold, so no prune was owed.
    ///
    /// Against the three questions:
    /// (1) A runtime fact about THIS repository: that a snapshot comes in two
    /// shapes at all, one of which carries geometry, is a property of what
    /// `CdpBackend` produces here — not of snapshots in general — and
    /// `browser_snapshot` is not in `default_core_tools()`, so the catalog line
    /// is the whole of what a model reads before deciding whether to fetch the
    /// schema.
    /// (2) A stronger model cannot guess it, and the failure is the silent
    /// kind: no other tool face says an observation comes in two shapes, so a
    /// model that assumed the ordinary one would never ask for the geometry it
    /// needs to place a coordinate click — and nothing would ever report that
    /// the geometry had been available all along.
    /// (3) Nothing else owns the sentence. The per-field doc on
    /// `BrowserSnapshotArgs::format` carries what `json` contains and how
    /// `max_chars` clamps it, which is why this line names the argument and its
    /// two values and then stops; restating the field docs here would be the
    /// same fact twice (判据 §1).
    ///
    /// The consumer is shipped and dispatched rather than promised:
    /// `resolve_format` refuses anything but the two values it names,
    /// `snapshot_body` produces the JSON from `CdpBackend`'s `state_json`, and
    /// a text-driver profile is told to switch rather than handed the text tree
    /// under a `json` label.
    ///
    /// ⚠️ **Anyone who changes a description raises this same scalar, and more
    /// than one of you is usually in flight.** Whoever lands must RE-MEASURE
    /// and set the ceiling to what the guard prints — never add your own delta
    /// to a number a sibling already moved.
    ///
    /// That sentence used to name "Tasks 16 and 19", which was a roster
    /// written on the day the answer happened to be two tasks long. A third
    /// (task 15, 2026-09-13) then had to raise it and was not on the list —
    /// 判据 §5, a 列举法 that was complete only at立法 time. The obligation is
    /// stated by what you did, not by who you are.
    ///
    /// 2026-09-13 (browser dual-engine, task 15): 114_525 -> 114_538 B, +13.
    /// **Both endpoints are readings taken in this round**, each with this
    /// ceiling temporarily set to `1` so the guard prints its own total, and
    /// the ONLY difference between the two runs is `runtime_manage`'s
    /// DESCRIPTION:
    ///   without the edit 114_525 B (94_929 catalog + 16_613 registry-only +
    ///                    1_039 injected + 1_944 bridge)
    ///   with the edit    114_538 B (94_942 catalog + the same three)
    /// Only the catalog component moved. The 114_525 endpoint independently
    /// reproduces the previous entry's own reading at this branch's BASE, so
    /// the +13 is a subtraction of two readings and not a count of a diff.
    /// Measured on macOS (aarch64-apple-darwin); the
    /// guard's "Largest" line printed `bash` at 4_740, which is the **Unix**
    /// assembly, so the +30 Windows gap recorded in the entries above is
    /// carried forward unchanged — this round does not touch `bash`, and does
    /// not widen or close that gap.
    ///
    /// What the bytes buy: `runtime_manage` installs 8 capabilities and its
    /// DESCRIPTION named 6. `fnm` had been installable and unannounced since
    /// the tool shipped, and `obscura` would have joined it this round — a
    /// capability the doctor's fix hint tells the model to install through a
    /// tool whose only self-description does not mention it (判据 §7: producer
    /// and consumer both present, no edge to the model). The list is no longer
    /// hand-maintained: `every_installable_capability_is_named_in_the
    /// _description` derives it from `installable_names()` and goes red for
    /// the next capability that arrives without a sentence.
    ///
    /// Against the three questions:
    /// (1) A runtime fact no schema can carry. `capability` is a free-form
    /// `Option<String>`, so the set of legal values exists nowhere in the
    /// schema; and `runtime_manage` is not in `default_core_tools()`, so this
    /// catalog line is the whole of what a model reads before deciding whether
    /// to fetch the schema at all.
    /// (2) A stronger model cannot infer it, and the failure is the silent
    /// kind: told the tool installs six things, it does not try the seventh,
    /// so nothing ever reports that the seventh was available.
    /// (3) Nothing else owns the sentence — the honest face,
    /// `installable_names().join(", ")` in the refusal, is only read AFTER the
    /// model has already guessed wrong.
    ///
    /// 2026-09-14 (browser dual-engine, task 16): 114_538 -> 114_669 B, +131.
    /// Measured, then attributed: the guard printed
    ///   114_669 B (95_073 catalog + 16_613 registry-only + 1_039 injected
    ///               + 1_944 bridge)
    /// against the previous entry's 114_538 B (94_942 catalog + the same three
    /// unchanged) — so the whole delta is the catalog component, and the only
    /// catalog description this round touched is `browser_session`'s. Its
    /// literal grew from 192 B to 323 B, which is the +131 exactly; the
    /// subtraction of the two totals and the length of the edited literal are
    /// two independent routes to the same number. Measured on macOS
    /// (aarch64-apple-darwin) — the guard's "Largest" line printed `bash` at
    /// 4_740, the Unix assembly, so the +30 Windows gap recorded above is
    /// carried forward unchanged and neither widened nor closed.
    ///
    /// What the bytes buy: one sentence naming `action='capabilities'`.
    /// Against the three questions:
    /// (1) The action's EXISTENCE is a runtime fact. Nothing else on the tool
    /// face says an engine capability table can be asked for, and a model that
    /// cannot ask has to discover each gap by tripping over it — one wasted
    /// turn per gap, on the engine that is now the default.
    /// (2) A stronger model cannot infer that obscura is the default engine,
    /// nor that it has gaps at all, so this does not become a cage: it names a
    /// door, it does not say what to do.
    /// (3) No other tool says it — `browser_session` owns the engine-switch
    /// surface. And the capability TABLE itself is deliberately NOT here
    /// (R2'): it is the action's RESULT, not prompt bytes, which is what keeps
    /// this entry at 131 B instead of four lines of engine prose per turn.
    /// `session::tests::the_description_points_at_the_action_and_does_not_carry_the_table`
    /// is the guard on that.
    ///
    /// 2026-09-20 (browser dual-engine, task 19): 114_669 -> 115_023 B, +354.
    /// * Measured, both ends, by flooring this constant to 1 and reading the
    ///   guard's own failure line — the only thing that prints the total:
    /// * before, on this branch's HEAD 62259c13e,
    ///   114_669 B (95_073 catalog + 16_613 registry-only + 1_039 injected
    ///   + 1_944 bridge), i.e. the constant was sitting EXACTLY on
    ///     the measurement with zero headroom, so none of this round was free;
    /// * with the first draft of the edit, 115_237 B (95_641 catalog + the
    ///   same three unchanged) — a delta of +568, all of it catalog, and the
    ///   edited literal was 568 B long, so the subtraction and the literal's
    ///   own length are two independent routes to the same number.
    /// * 568 is over the 400 B pruning threshold, so the sentence was pruned
    ///   (see below) to 354 B and the ceiling is the pruned value.
    /// * Measured on macOS (aarch64-apple-darwin) — the guard's "Largest" line
    ///   printed `bash` at 4_740, the Unix assembly, so the Windows gap
    ///   recorded in the 2026-09-13 entry is carried forward unchanged.
    ///
    /// What the bytes buy: one sentence naming `action='switch_engine'`, its
    /// two engine values, the three things a switch carries, and the fact that
    /// page state and every live ref do not survive it.
    /// Against the three questions:
    /// (1) All of it is runtime fact. The action's existence, its `engine`
    /// argument's two spellings, and what a switch COSTS are things no model
    /// can infer: the cost is a property of this implementation (the two
    /// engines persist different formats, so the state is re-stated over CDP
    /// rather than handed over), and a model that learns it by losing a
    /// half-filled form learns it too late.
    /// (2) A stronger model still cannot know that obscura and chromium keep
    /// incompatible stores. It is not a cage — it names a door and its price,
    /// and says nothing about when to walk through it. The first draft DID say
    /// that ("use it when a page renders wrong"); that clause is exactly what
    /// the prune removed, under R9's first ruler.
    /// (3) `browser_session` owns the engine-switch surface, so no other tool
    /// says it. What another PLACE says is the exhaustive list of what moves
    /// and what does not: `browser::engine::describe_for_tool`, which is the
    /// RESULT of `action='capabilities'` and therefore costs nothing on a turn
    /// that never asks. The first draft carried that list here, in full, for
    /// 214 B per turn; the pruned sentence keeps the three carried clauses
    /// (the count `MigrationState` has fields) and points at the result for
    /// the rest. That is the same R2' split the 2026-09-14 entry made for the
    /// capability table itself.
    /// 2026-09-20 (browser dual-engine, whole-branch fix round): 115_023 ->
    ///   115_154 B, +131 — and the +131 is a NET of two edits in opposite
    ///   directions, which is why it is not the length of anything.
    ///   `browser_emulate`'s DESCRIPTION shrank 256 -> 246 B (-10) when the
    ///   sentence that was false in every one of its six claims was replaced by
    ///   the measured one; `browser_snapshot`'s grew 168 -> 309 B (+141).
    ///   Measured, both ends, by flooring this constant to 1 and reading the
    ///   guard's own failure line — the only thing that prints the total:
    ///   115_154 B, made of 95_558 catalog, 16_613 registry-only, 1_039
    ///   injected and 1_944 bridge. ⚠️ Two routes to this number disagreed by
    ///   4 B on the first attempt, and the ARITHMETIC was the wrong one: the fix
    ///   report had quoted the new emulate string as 250 B from the wrong draft.
    ///   Rebuilt from the source literals (`\`-continuations eat the following
    ///   line's indent), 115_154 less 141 plus 10 is 115_023 exactly, so the
    ///   previous entry's "flush, zero headroom" was right and the slack was
    ///   imaginary. Three numbers agreeing is what makes this one quotable
    ///   (判据 §18).
    ///
    /// What the +141 bytes buy: one clause telling the model that on obscura a
    /// clickable whose only signal is a JS listener earns no ref, and naming the
    /// two things that reach it anyway — `format="json"`, which carries a rect
    /// for exactly those nodes, and a coordinate click.
    /// Against the three questions:
    /// (1) All of it is runtime fact, and measured rather than argued: obscura's
    /// capture reports no `DOMSnapshot.isClickable`, so `roles::is_interactive`'s
    /// sixth disjunct can never fire there, and that whole class of element is
    /// absent from the tree. No model can derive which of two engines reports a
    /// protocol field. The door is measured too — `qa/browser_dual/run.sh switch`
    /// asserts the ref-less node is in the json face WITH a non-zero rect, so the
    /// sentence is not allowed to promise a door that does not open (判据 §14).
    /// (2) It is not a cage. It states a fact and names two verbs; it says
    /// nothing about when to snapshot or what to click. The first draft nearly
    /// said "so prefer coordinates on obscura" — that clause is strategy and was
    /// cut under R9's first ruler.
    /// (3) Nothing else says it to the MODEL. The capability table cannot: every
    /// row there names a `browser_*` verb it gates, and no verb dispatches
    /// "mint a ref". `browser_session{action:"capabilities"}` is a RESULT that
    /// costs nothing on a turn that does not ask — and a model that cannot find
    /// a ref does not know to ask. The FACT has three other owners and none of
    /// them is model-facing: `fetch_obscura`'s tests (`clickable_hint` is never
    /// `Some`), the QA stage's two-sided pin, and FL §3.12's narrowed
    /// interchangeability sentence.
    /// **Expiry, stated where it can be acted on:** this clause is one of the
    /// three things `qa/browser_dual/run.sh switch`'s failure text names for
    /// deletion when obscura starts reporting the signal. It is not permanent
    /// prose; it is a dated fact with a guard that reddens when it expires.
    ///
    /// 2026-09-12 (canvas drawing infrastructure, task 2): 114_393 ->
    /// 115_174 B, measured on Linux (95_578 catalog + 16_613 registry-only +
    /// 1_039 injected + 1_944 bridge); the only red test was this one and
    /// the delta (+781 B) is `canvas`'s new runtime-facts paragraph, whole.
    /// Three questions: (1) the `path` variant's command subset, its 64 KiB
    /// cap and its shape-local coordinate frame, "reveal is playback, not
    /// live animation", and "sketch jitter is seeded from the shape id" are
    /// facts of this repository's contract and Panel, not of SVG; (2) the
    /// canvas schema is registered conditionally (`canvas_store`), so this
    /// catalog line is the whole of what a model reads before deciding to
    /// fetch it — the shape/field inventory is what lets it decide; (3)
    /// `canvas` is the sole owner of every sentence (the contract's field
    /// docs say what a field IS; this says what the deployment DOES with
    /// it). The style-panel gallery of hand-drawn looks was deliberately
    /// kept out (spec D10): prompt knowledge, not a runtime fact.
    ///
    /// 2026-09-20 (merge of origin/main into the browser dual-engine main):
    /// the two ledgers above both start from 114_393 and moved it
    /// independently — this branch to 115_154, origin/main to 115_174 for the
    /// canvas paragraph. The merged catalog was RE-MEASURED with this ceiling
    /// floored to `1`: the guard printed 115_904 B (96_308 catalog + 16_613
    /// registry-only + 1_039 injected + 1_944 bridge), on macOS
    /// (aarch64-apple-darwin, `bash` at 4_740 so the Unix assembly). That is
    /// 31 B LESS than the sum of the two deltas (761 + 781 = 1_542 over
    /// 114_393 would give 115_935), which is exactly why this ledger forbids
    /// deriving a ceiling by addition. No description was edited in the
    /// merge; the +30 Windows gap recorded above is carried forward unchanged.
    ///
    /// 2026-09-24 (`al` CLI rename): 115_904 -> 115_911 B (+7), all of it
    /// `hooks_manage` (1_015 -> 1_022), measured on macOS both ends: its
    /// approval sentence named `aleph hooks test`, a command only the server
    /// binary has, and now names `aleph-server hooks test`. A correction to an
    /// existing runtime fact, not a new sentence.
    ///
    /// 2026-09-25 (context-slim round, B1): 115_911 -> 115_888 B (-23), all of
    /// it `ctx_search`'s DESCRIPTION (352 -> 329 B — it now says each query
    /// returns section text, several queries go in one call, and repeats are
    /// marked; it dropped a restated chunk size the index owns). Lowered, not
    /// left as headroom: slack above a measurement is allowance already issued
    /// (判据 §13). Read off this test's panic with the ceiling floored to `1`
    /// on macOS (aarch64-apple-darwin): 96_292 catalog + 16_613 registry-only +
    /// 1_039 injected + 1_944 bridge, `bash` at 4_740 (the Unix assembly), so
    /// the +30 Windows gap recorded above is carried forward unchanged.
    ///
    /// 2026-09-26 (C1 browser_network mock routes): 115_904 -> 116_114 B,
    /// measured on Linux (96_518 catalog + 16_613 registry-only + 1_039
    /// injected + 1_944 bridge); the only red test was this one and the
    /// delta (+210 B) is `browser_network`'s DESCRIPTION naming its four new
    /// mock actions, whole. Three questions: (1) the action inventory with
    /// each action's required field, and the `driver="cdp"` gate, are runtime
    /// facts the model cannot infer — the refusal only names the door AFTER a
    /// wasted call; (2) the per-field detail (status default, the 256 KiB
    /// body cap, abort carrying no material) stays in the JsonSchema doc
    /// comments, not here; (3) no other tool names the mock surface — the
    /// capability table is a runtime answer, not catalog bytes the model
    /// reads before choosing the tool. The pre-change headroom was 15 B, so
    /// no amount of tightening could name four actions within the old
    /// ceiling.
    ///
    /// 2026-09-28 (merge of origin/main into local main): the two ledgers
    /// above both start from 115_904 and moved it independently — local to
    /// 116_114 for the browser_network mock paragraph, origin/main to
    /// 115_888 via the `al` rename (+7) and context-slim B1 (-23). The
    /// merged catalog was RE-MEASURED with this ceiling floored to `1` on
    /// Linux (x86_64-unknown-linux-gnu, `bash` at 4_740 so the Unix
    /// assembly): 116_072 B (96_476 catalog + 16_613 registry-only + 1_039
    /// injected + 1_944 bridge). No description was edited in the merge, so
    /// the +30 Windows gap recorded above is carried forward unchanged. As
    /// the 2026-09-20 entry already established, this ledger forbids deriving
    /// a ceiling by addition.
    ///
    /// 2026-09-28 (C2 browser_record tool): 116_072 -> 116_150 B, RE-MEASURED
    /// with this ceiling floored to `1` on Linux (96_554 catalog + 16_613
    /// registry-only + 1_039 injected + 1_944 bridge); the only red test was
    /// this one and the delta (+78 B) is `browser_record`'s whole DESCRIPTION
    /// (78 bytes, itself pinned ≤80 by the tool's own
    /// `description_stays_within_the_80_byte_discipline`). Three questions:
    /// (1) the action inventory (start/stop/status) and the `driver="cdp"`
    /// gate are runtime facts the model cannot infer — the refusal only names
    /// the door AFTER a wasted call; (2) every per-field detail (fps range,
    /// quality, codec-by-extension, the managed default's location) lives in
    /// the JsonSchema doc comments, not here — the description names the verb
    /// and the three actions, nothing more; (3) no other tool names the
    /// record surface — the capability table is a runtime answer
    /// (`browser_session{action:"capabilities"}`), not catalog bytes.
    ///
    /// 2026-10-01 (C3 browser_qa tool): 116_150 -> 116_230 B, measured by
    /// this test's own failure line on Linux (96_634 catalog + 16_613
    /// registry-only + 1_039 injected + 1_944 bridge); the delta (+80 B) is
    /// `browser_qa`'s whole DESCRIPTION (80 bytes, pinned ≤80 and
    /// byte-for-byte by the tool's own
    /// `description_stays_within_the_80_byte_discipline`). Three questions:
    /// (1) the verb's existence and its one-call verdict shape are not
    /// inferable — the alternative (hand-assembling wait_for + console +
    /// network + screenshot) is exactly what the tool replaces, and no
    /// refusal anywhere names it; (2) every per-field detail (expectation
    /// polarity, the three check flags' driver split, the screenshot
    /// evidence rule, the timeout window) lives in the JsonSchema doc
    /// comments — the description names the verb and the check dimensions,
    /// nothing more; (3) no other tool names the QA surface — the
    /// `error_events` row is a runtime answer
    /// (`browser_session{action:"capabilities"}`), not catalog bytes.
    /// 2026-10-01 (C4 session_decompress tool + session_compact description
    /// growth): 116_230 -> 117_174 B, measured by this test's own failure
    /// line on the Context Fabric branch (97_578 catalog + 16_613
    /// registry-only + 1_039 injected + 1_944 bridge); the delta (+944 B) is
    /// `session_decompress`'s whole DESCRIPTION (T2, decompress.rs) plus the
    /// `session_compact` DESCRIPTION addition teaching proactive folding
    /// (T4). Three questions: (1) the verbs' existence and their
    /// division-of-labour contract (decompress = verbatim restore, compact =
    /// fold, ctx_search = search) are not inferable — after a fold NOTHING in
    /// the window names the way back, and the nudge only teaches folding,
    /// not restoration; (2) every per-field detail (from_seq/to_seq paging,
    /// hard-retire honesty, quality tags) lives in the JsonSchema doc
    /// comments — the descriptions name the verbs and the contract, nothing
    /// more; (3) no other tool names the restore surface — `list_folds` is a
    /// runtime answer (session_decompress{action:"list"}), not catalog
    /// bytes.
    /// 2026-10-06 (terminal capability parity A4): 117_174 -> 117_865 B,
    /// measured by this test's own failure line on Linux (96_901 catalog +
    /// 16_613 registry-only + 1_039 injected + 1_944 bridge + 1_368
    /// canonical). The legacy `terminal` catalog description (677 B) is gone;
    /// go blind to them) replace it: +691 B. Three questions: (1) each verb's
    /// existence, its `session_id` requirement and its read-only guarantee
    /// are not inferable from a bare name — and `attach` is a verb the single
    /// `terminal` tool never exposed; (2) per-field detail lives in the
    /// schema, the descriptions carry the verb and the read-only contract
    /// only; (3) no other tool names the terminal-observation surface.
    /// 2026-10-15 (offline telephone lifecycle tools): 118_383 B before the
    /// remote browser-companion addition, measured by this guard on Linux:
    /// 97_420 catalog + 16_612 registry-only + 1_039 injected + 1_944 bridge
    /// + 1_368 canonical. The five new descriptions total 519 B (104
    ///   initiate, 95 answer, 96 hangup, 104 cancel, 120 status); the
    ///   registry-only subtotal is 1 B below the previous measurement. Three
    ///   questions: (1) the own-binding/approval boundary and the distinction
    ///   between cancellation acceptance and cleared playback are not inferable
    ///   from the tool names; (2) argument details remain in the schemas, and
    ///   the descriptions state only the operation and its authority/result
    ///   boundary; (3) no existing tool exposes these telephone lifecycle
    ///   operations.
    ///
    /// 2026-10-07 (#48 browser_companion tool): +194 B, measured by this
    /// guard's Linux ledger after the telephone additions; the delta is the
    /// whole DESCRIPTION. Three questions: (1) the verb (a managed,
    /// sandbox-approved long-lived service whose page the viewer shows) is not
    /// inferable from bash/browser_open, and no refusal names it; (2) every
    /// per-field detail (argv/cwd/timeout bounds, the handshake, owner-only
    /// status/stop) lives in the JsonSchema doc comments; (3) no other tool
    /// names the managed-companion surface.
    ///
    /// 2026-11-21 (severed-wire audit, executor slice): 118_577 -> 120_318 B
    /// (+1_741), the whole of three descriptions that were already shipping on
    /// every request and that nothing measured: `team_task_control` (366 B),
    /// `task_exit_journal` (368 B) and `capability_projection_diagnostics`
    /// (1_007 B). No existing description was edited, so the delta is those
    /// three constants and nothing else. Three questions: (1) the verbs
    /// (pause/resume/hard-retry/skip/cancel a coordinated task; write the
    /// exit journal a reviewer reads; drive the capability runtime's
    /// diagnostic surface) are runtime facts the model cannot infer from the
    /// tool names, and a refusal names the door only AFTER a wasted call;
    /// (2) every per-field detail (the `filter` keyword, the `tool_name` /
    /// `plane` / `duration_ms` arguments, the journal's list fields) lives in
    /// the JsonSchema doc comments, not here; (3) no other tool names these
    /// three surfaces.
    // The ledger above names runtime identifiers (`JsonSchema` and friends)
    // as prose; `doc_markdown` would flag every one of them.
    #[allow(clippy::doc_markdown)]
    // Research contributes 318 bytes for the evidence and approval boundary.
    // workspace_document adds 199 bytes for optimistic writes and retries.
    // worktree_manage adds 472 measured bytes for the thirteen authenticated actions.
    const CATALOG_DESCRIPTION_CEILING_BYTES: usize = 121_307;
    #[test]
    fn catalog_description_bytes_ratchet() {
        let catalog: usize = BUILTIN_TOOL_DEFINITIONS
            .iter()
            .map(|def| def.description.len())
            .sum();
        let registry_only: usize = REGISTRY_ONLY_DESCRIPTIONS
            .iter()
            .map(|(_, desc)| desc.len())
            .sum();
        let injected: usize = INJECTED_TOOL_DESCRIPTIONS
            .iter()
            .map(|(_, desc, _)| desc.len())
            .sum();
        let bridge: usize = BRIDGE_TOOL_DESCRIPTIONS
            .iter()
            .map(|(_, desc, _)| desc.len())
            .sum();
        let total = catalog + registry_only + injected + bridge;
        println!("description measurement: total={total}");

        let mut largest: Vec<(&str, usize)> = BUILTIN_TOOL_DEFINITIONS
            .iter()
            .map(|def| (def.name, def.description.len()))
            .chain(
                REGISTRY_ONLY_DESCRIPTIONS
                    .iter()
                    .map(|(name, desc)| (*name, desc.len())),
            )
            .chain(
                INJECTED_TOOL_DESCRIPTIONS
                    .iter()
                    .map(|(name, desc, _)| (*name, desc.len())),
            )
            .chain(
                BRIDGE_TOOL_DESCRIPTIONS
                    .iter()
                    .map(|(name, desc, _)| (*name, desc.len())),
            )
            .collect();
        largest.sort_by_key(|(_, len)| std::cmp::Reverse(*len));
        largest.truncate(5);

        assert!(
            total <= CATALOG_DESCRIPTION_CEILING_BYTES,
            "builtin tool descriptions total {total} B ({catalog} B catalog + {registry_only} B \
             registry-only + {injected} B injected + {bridge} B bridge), over the ceiling of \
             {CATALOG_DESCRIPTION_CEILING_BYTES} B. These \
             bytes ship in every request that lists these tools. Largest: {largest:?}. Answer \
             the three questions documented on CATALOG_DESCRIPTION_CEILING_BYTES before \
             raising it."
        );

        // A ceiling over an empty measurement is not a ceiling. If either half
        // ever stops carrying descriptions, this guard must fail loudly rather
        // than certify the remainder as the whole surface — that is exactly how
        // it spent its life bounding the catalog alone.
        assert!(
            catalog > 10_000,
            "catalog descriptions measured only {catalog} B — the guard is no longer reading \
             the descriptions it exists to bound"
        );
        assert!(
            registry_only > 10_000,
            "registry-only descriptions measured only {registry_only} B — the guard has lost \
             sight of the tools that reach the model without a catalog entry"
        );
        // The floor here is only `> 0`, and deliberately so: this half is one
        // tool, so any number that reads like a size would be a magic constant
        // guessing at `subagent`'s length. What it has to catch is what the
        // other two floors catch — the half going silent, which is how a
        // census stops bounding a surface while still passing.
        assert!(
            injected > 0,
            "injected descriptions measured 0 B — the guard has lost sight of the tools the \
             per-request tool service pushes onto the model's list"
        );
        assert!(
            bridge > 0,
            "bridge descriptions measured 0 B — the guard has lost sight of the tools the MCP \
             bridge installs directly into the registry run_loop snapshots"
        );
    }

    /// Schema bytes of the per-request injected surface.
    ///
    /// **Scope, stated plainly so this is not read as more than it is:** this
    /// bounds the schemas of the two NON-CATALOG shapes —
    /// `INJECTED_TOOL_DESCRIPTIONS` and `BRIDGE_TOOL_DESCRIPTIONS` — and
    /// nothing else. Catalog and registry-only tool schemas are NOT measured
    /// here or anywhere: `BuiltinToolDefinition` carries no schema field, so
    /// reaching them means constructing every tool. That is a real remaining
    /// gap, not a claim this constant quietly covers, and it is why the name
    /// says `NON_CATALOG_` instead of `SCHEMA_`.
    ///
    /// Why these two surfaces earn a schema bound when the catalog has none:
    /// they are reachable without an instance (a `fn() -> Value` per entry),
    /// and their tools are core — `subagent` and five of the six bridge tools
    /// are in `default_core_tools()`, so progressive disclosure never collapses
    /// them, and `truncate_tool_descriptions` does not apply to schemas at all.
    /// These bytes go out in full. Both are also surfaces with no catalog entry
    /// to review, so schema growth here is exactly the growth nobody sees.
    ///
    /// Measured, not computed: the failure prints the live number.
    ///
    /// History: 2026-08-11, first measurement — 8,834 B: `subagent` 6,584 B
    /// plus 2,250 B across the six MCP bridge tools (301–418 B each). The round
    /// that added `subagent`'s per-call `context` / `fork_turns` arguments grew
    /// that schema by ~0.6 KB and no guard in the repository could observe it;
    /// that is what put the third registration shape on the map at all, and
    /// asking the same question once more turned up the fourth.
    ///
    /// For scale, `subagent`'s schema alone outweighs every tool DESCRIPTION in
    /// the repository except `desktop`'s. Nothing is trimmed here — this round
    /// bought the ability to see these bytes; cutting argument prose is a
    /// separate judgement against the three questions, not a measurement
    /// change.
    ///
    /// 2026-10-06 (terminal capability parity A4): 8_834 -> 10_253 B,
    /// measured by this test's own failure line. The six canonical
    /// BUILTIN_TOOL_DEFINITIONS row owns their schemas; boot's
    /// `tool_catalog_init.rs` derives the runtime catalog rows from the
    /// canonical registry descriptors), and the ratchet now measures them via
    /// `attach` 196 each, `list`/`status` 62 each). Three questions: (1) the
    /// `until` / `timeout_ms` semantics (defaults, clamp, never refused) are
    /// runtime facts the model cannot infer; (2) argument prose is already
    /// one sentence per field; (3) no other surface states them.
    const NON_CATALOG_SCHEMA_CEILING_BYTES: usize = 10_253;

    #[test]
    fn non_catalog_tool_schema_bytes_ratchet() {
        let mut sizes: Vec<(&str, usize)> = INJECTED_TOOL_DESCRIPTIONS
            .iter()
            .chain(BRIDGE_TOOL_DESCRIPTIONS.iter())
            .map(|(name, _, schema)| (*name, schema().to_string().len()))
            .collect();
        let total: usize = sizes.iter().map(|(_, len)| len).sum();
        println!("non-catalog schema measurement: total={total}");
        sizes.sort_by_key(|(_, len)| std::cmp::Reverse(*len));

        assert!(
            total <= NON_CATALOG_SCHEMA_CEILING_BYTES,
            "non-catalog tool schemas total {total} B, over the ceiling of \
             {NON_CATALOG_SCHEMA_CEILING_BYTES} B. Per tool: {sizes:?}. These ship uncollapsed on \
             every request that attaches the tool — an argument's `description` here costs the \
             same as one in the tool's own DESCRIPTION. Answer the three questions documented \
             on CATALOG_DESCRIPTION_CEILING_BYTES before raising it."
        );

        // A ceiling over an empty measurement is not a ceiling — the same
        // non-vacuity the description ratchet learned to assert. `to_string()`
        // on a `Value::Null` is 4 bytes, so a schema constructor that lost its
        // body would still register; the floor is what catches it.
        assert!(
            total > 100,
            "non-catalog tool schemas measured only {total} B — the guard is no longer reading \
             the \
             schemas it exists to bound"
        );
    }

    /// Schema bytes carried by the registry map — the catalog half and the
    /// registry-only half at once.
    ///
    /// One number covers both because the catalog has no schema of its own.
    /// `agent_init` builds the model's tool list from `BUILTIN_TOOL_DEFINITIONS`
    /// for name and description, then attaches parameters from
    /// `tool_registry.get_tool_schema(def.name)` — a lookup of
    /// `UnifiedTool.parameters_schema` — and completes the tail from that same
    /// map. So "the catalog entry's schema" IS a registry-map entry, and a
    /// catalog tool absent from the map ships with no parameters at all.
    ///
    /// **What this bounds, precisely.** The map as built with NOTHING wired:
    /// `register_core_tools` plus `register_optional_tools` with every
    /// dependency `None` and a default config. That is the unconditional
    /// subset — the schemas that go out in every deployment regardless of what
    /// is configured — and it is deterministic, which a ceiling has to be.
    ///
    /// **What it does not bound**, stated here rather than left to be
    /// discovered: tools the constructor registers only when their dependency
    /// is live (memory, generation, cron/heartbeat, teams, desktop) carry
    /// schemas this number does not contain. They are enumerated by
    /// `tools_without_an_unconditional_schema_are_pinned` rather than waved at,
    /// so the residue is a list someone can shorten, not a vague caveat.
    ///
    /// Note the asymmetry with descriptions: `truncate_tool_descriptions`
    /// defaults to false so every description ships in full, while a non-core
    /// tool's schema IS collapsed by progressive disclosure. This ceiling is
    /// therefore an upper bound — what a `[tools] core = ["*"]` install pays,
    /// and what any install pays for its core set.
    ///
    /// History: 2026-08-11, first measurement — 90,215 B across 50 tools.
    /// Until this round no schema in the repository was measured at all; the
    /// `subagent` round exposed the gap, and the catalog and registry halves
    /// turned out to be reachable after all — not through the catalog table,
    /// but through the same registration functions production calls.
    ///
    /// The number is the finding. 90,215 B of schema sits beside 97,277 B of
    /// description: the argument schemas are very nearly a SECOND copy of the
    /// tool surface, and they were the unmeasured half the whole time. Largest
    /// on first measurement: `desktop` 17,014 B — one tool, more than a sixth
    /// of the total, and about 1.5x its own (already largest) description —
    /// then `loop_graph` 6,368, `goal` 4,985, `scratchpad` 3,891, `self_config`
    /// 3,553. Nothing is trimmed in this round; measuring and cutting are
    /// separate acts, and cutting an argument description is a judgement about
    /// what the model can still call correctly without it.
    ///
    /// 2026-08-12, the human-gate round: 90,215 -> 91,517 B (+1,302 B).
    /// `ask_user` gained a `questions[]` list form and `scratchpad` a
    /// `request_approval` action. Both tools are in `default_core_tools`, so
    /// this is paid on every request, not on demand.
    ///
    /// **Most of it is structural, not prose.** `AskUserQuestionArg` is an
    /// object nested inside an array, and its `choices` field re-inlines the
    /// whole `AskUserChoice` untagged enum that the flat `choices` field
    /// already inlines — a schema generator emits that shape twice whether or
    /// not a single word of documentation is attached to it. Argument doc
    /// comments were trimmed to what the schema cannot state on its own (a
    /// default, or a relationship to another field, -282 B against the first
    /// draft) and the semantics left to live once in `DESCRIPTION`; that is the
    /// whole of the prose half. Against the three questions: (1) the remaining
    /// argument descriptions are defaults and field relationships, which are
    /// runtime facts; (2) a stronger model still cannot guess that omitted ids
    /// become `q1`, `q2`, …; (3) the removed sentences said what `DESCRIPTION`
    /// already says, which is precisely the near-repeat question 3 is about.
    ///
    /// The alternative — dropping the flat `question`/`choices` pair so only
    /// one shape is emitted — was rejected: it is the shape every existing
    /// prompt, skill and transcript produces, and paying ~1.3 kB to keep them
    /// working is cheaper than a silent argument-shape break.
    ///
    /// 2026-08-14, the loop-graph event-bus round: 91,517 -> 91,851 B (+334 B).
    /// `loop_graph` gained three action variants (impact/export/snapshot) plus
    /// the `format`/`op` fields. The batch PAID its way first: the same tool's
    /// pre-existing prose was cut from 6,368 B to 6,702 B net (+334 against
    /// the base), i.e. 620 B of the new shape was funded by deleting
    /// redundant docstrings (verb lists the enum already states,
    /// cross-references, hedges). Against the three questions for what
    /// remains: (1) `op="capture"|"list"|"diff"` and the impact/export
    /// semantics are runtime facts; (2) a stronger model cannot infer them;
    /// (3) nothing else says them.
    ///
    /// 2026-08-15, the loop-graph audit-log round: 91,851 -> 92,581 B
    /// (+730 B). Same decomposition discipline as the DESCRIPTION ceiling
    /// above: with this round's changes stashed the base measured 92,198 B,
    /// so +347 B is unowned drift from after 2026-08-14 (the suite that would
    /// have priced it was not run); this round's own share is +383 B, all of
    /// it on `loop_graph` (6,702 -> 7,085 B): the `events` action variant,
    /// its `limit` field, and one clause documenting the `daily` cadence
    /// alias the store already ranked. Same three answers: action/field
    /// names are runtime facts, unguessable, owned by no other tool.
    ///
    /// 2026-08-16, the workflow-graph fusion round: 92,581 -> 92,746 B
    /// (+165 B), all of it on `loop_graph` (7,085 -> 7,250 B): the `workflow`
    /// kind enum value, its one-line variant doc, and the `workflow:` prefix
    /// in the `id` field's doc line. The batch paid its way first — the
    /// variant doc was drafted at four lines (~240 B of mechanics prose) and
    /// cut to one, the rationale moving to a `//` comment that never ships
    /// (see `loop_graph/types.rs`). What remains is the floor: (1) the enum
    /// value and the prefix are runtime facts — the model cannot register a
    /// workflow node without them; (2) unguessable; (3) owned by no other
    /// tool.
    ///
    /// 2026-08-17: 92_746 -> 92_798 B (+52 B), NONE of it this branch's.
    /// The +52 B is unowned drift that arrived with origin/main's
    /// voice-refactor merge (`5ae1814ad`) — verified by an empty diff of
    /// this file against main and by the ratchet failing identically on the
    /// merge base before any canvas change existed. Re-pinned to the
    /// measured figure so the gate is red for the next real spender, not
    /// for the bystander. The `canvas` tool added the same day contributes
    /// ZERO here by construction: its registration gates on
    /// `BuiltinToolConfig::canvas_store`, so its schema is absent from the
    /// unconditional map this ratchet measures (it is pinned in
    /// `tools_without_an_unconditional_schema_are_pinned` instead).
    /// 2026-08-19: 92_798 -> 94_095 B for `plugin_manage`'s argument schema
    /// (+1,297 B). Three fields and a seven-variant action enum; the costly
    /// part is the per-variant doc on `PluginAction`, which is what lets the
    /// model pick `config_get` before `config_set` instead of guessing.
    /// 2026-08-19 (measured): 94_095 -> 94_877 B (+782 B across two rounds).
    ///
    /// Round 1 (origin plugin ecosystem): 94_095 -> 94_661 B (+566 B), the
    /// four owner-trust variants on `PluginAction` plus the `enforce` field,
    /// arriving with the trust policy's first producer. Against the three
    /// questions: (1) runtime facts — `trust_status` is the only way to learn
    /// whether this deployment enforces, and the variant docs are where
    /// "vouch for" and "turn a plugin off" stop being synonyms; (2)
    /// unguessable, and guessing wrong means calling `untrust` when the
    /// operator asked for a plugin to stop, which leaves it running; (3) no
    /// other tool speaks about owner trust.
    ///
    /// Round 2 (§2.3 round): 94_661 -> 94_877 B (+216 B), measured after the
    /// binary-build repair (the delimiter fix in `start/mod.rs`'s cron block:
    /// `Some(tokio::spawn(async move {` closed with `});` instead of `}));`)
    /// restored `cargo test -p alephcore --lib` — the previous 94_095 figure
    /// had been arithmetic (92_798 + 1_297) on a claimed delta, not a
    /// measurement. Against the three questions for the +216 B: (1) runtime
    /// facts — a sub-agent prompt now threads `ResolvedContext` so
    /// `<environment_context>`, `## Operating Envelope`, and sandbox posture
    /// reach every layer that reads one, and `plugin_manage`'s three
    /// questions reach the model with their measured delta instead of an
    /// arithmetic one; (2) unguessable without the harness structure; (3) no
    /// other tool speaks about the sub-agent envelope.
    ///
    /// 2026-08-20 (measured): 94_877 -> 96_006 B (+1,129 B), the marketplace
    /// half of `plugin_manage` — five `marketplace_*` variants on
    /// `PluginAction` with their per-variant docs, plus the `source` and
    /// `query` fields and the widened doc on `name` (it now addresses either a
    /// plugin id or a marketplace name, and a field whose subject depends on
    /// the action has to say so or the model will send a plugin id to
    /// `marketplace_remove`). Against the three questions: (1) runtime facts —
    /// `source` accepts three shapes (`owner/repo`, a GitHub URL, a local
    /// directory) and which one it is decides everything downstream, while
    /// `marketplace_browse`'s doc is where "reads the local cache" lives, so
    /// an empty answer is read as "sync first" rather than "there is nothing";
    /// (2) unguessable — nothing in the names says that browse does not fetch
    /// or that add both registers and fetches; (3) no other tool owns the
    /// marketplace vocabulary.
    /// 2026-08-22 (measured, raised from 96_006): 96_006 → 99_700 B (+3_694 B).
    /// Pre-existing drift: the desktop family's parameter schemas grew
    /// with `ax_query_*` / `ax_snapshot` / `gui_locate` / `set_of_marks`
    /// (each adding nested object schemas for `interactable`,
    /// `region`, `set_value` actions), and the loop_graph / goal /
    /// scratchpad / self_config tools added either more
    /// per-action discriminants or a new optional `agent_id` field.
    /// The 88 B of headroom above the current measured value is
    /// small — the schema side is more sensitive than the description
    /// side because adding a new enum variant to a `#[schemars(...)]`
    /// parameter is a 1-line change that's easy to miss.
    /// Against the three questions: (1) runtime facts — each tool's
    /// parameter schema carries the only place to declare its required
    /// fields, their types, and (for unions) which discriminator picks
    /// which shape — these are the facts the model acts on at call
    /// time; (2) unguessable — `desktop.som.set_value` / `ax_action` /
    /// `ax_locate` each describe an accessibility-API target that the
    /// model has no other source of truth for, and the new
    /// `loop_graph` `direction: traversal | query` discriminator
    /// disambiguates two path grammars the model cannot guess; (3) every
    /// schema is bound to a tool with a real caller — the registry
    /// schema total is the sum of every tool the daemon advertises to
    /// the LLM, so any active tool is a live consumer.
    /// 2026-08-28 (measured, raised from 99_700): 99_612 → 100_254 B (+642 B).
    /// Both endpoints are real measurements. The ATTRIBUTION that stood here —
    /// "the `element` parameter that `81b0cdc76` (\"desktop: element tokens\")
    /// added to both desktop argument structs" — was read off a diff, and it
    /// was wrong in both directions at once.
    ///
    /// 2026-08-29 (corrected, by rebuilding both trees and measuring): three
    /// points, `81b0cdc76^` (`a1c218e06`) / `81b0cdc76` / HEAD, each a full
    /// `unconditional_registry_map()` measurement:
    ///
    /// | tool | `81b0cdc76^` | `81b0cdc76` | HEAD |
    /// |---|---|---|---|
    /// | `desktop`    | 20,404 | 20,275 | 20,275 |
    /// | `loop_graph` |  7,466 |  7,466 |  8,235 |
    /// | `bash`       |  2,228 |  2,228 |  2,230 |
    /// | **total**    | **99,612** | **99,483** | **100,254** |
    ///
    /// `81b0cdc76` moved the schema total by **−129 B**: it made the thing it
    /// was blamed for **smaller**. Its own commit note said so — "the batch
    /// struct's `pid` doc stopped duplicating `DesktopArgs::pid`'s rail
    /// paragraph (schema ratchet still fits without a raise)" — and it paid
    /// for the element-token contract on the DESCRIPTION ceiling instead
    /// (+244 B, measured, in the same commit). The attribution was written on
    /// the wrong ratchet six days later, reaching for the most memorable
    /// recent desktop change.
    ///
    /// What the +642 B actually is:
    ///
    /// * **`loop_graph` +769 B** — `83273e77b` ("loop_graph: types: shout
    ///   DOCUMENTATION-ONLY on Arbitrates and Feeds"), a commit whose entire
    ///   diff is thirteen lines of prose on two `EdgeKind` variants. `EdgeKind`
    ///   derives `JsonSchema`, so a doc comment on a nested enum variant is
    ///   rendered into the parameter schema's `description` and shipped to the
    ///   model on every request. Two paragraphs explaining that these verbs are
    ///   inert now cost more per request than most tools' entire schema. It is
    ///   the only commit in the range touching either file that feeds this
    ///   tool's schema.
    /// * **`bash` +2 B** — `ce0bf2660`, the only commit in the range touching
    ///   `bash_exec.rs`.
    /// * **`desktop` −129 B** — `81b0cdc76`, above.
    ///
    /// Two lessons, both already in the criteria list and both re-earned here:
    /// a doc comment on a `JsonSchema` type is not free, and **a total is not
    /// an attribution** — this one was exactly right while its roster was
    /// wrong in three places, two of them in opposite directions.
    /// [`REGISTRY_SCHEMA_BASELINE`] exists so the next author is handed the
    /// decomposition instead of rebuilding two worktrees to find that out.
    ///
    /// Set flush against the measurement, not above it. The previous entry
    /// left 88 B of headroom and the entry before that left none; headroom is
    /// not bookkeeping, it is a pre-authorised allowance that the next author
    /// spends without an edit here. Zero headroom means the next byte costs a
    /// deliberate paragraph, which is the whole mechanism.
    /// 2026-08-31: 102_639 -> 104_134 B (+1_495), all of it `search`
    /// (387 -> 1_882). Not read off a diff: the guard's own per-tool ledger
    /// names `search` as the only row that moved, which is what this table was
    /// built for after the last attribution turned out to be backwards.
    ///
    /// Five parameters and their descriptions: `recency` (a four-value enum),
    /// `domains`, `exclude_domains`, `full_content`, `provider`. The schema
    /// half is where the model reads what values are legal, and the four
    /// freshness buckets are a closed set it cannot guess — before this round
    /// every provider's mapper answered `None` for anything it did not
    /// recognise, so a caller passing "7d" got an unconstrained search while
    /// believing it had constrained one.
    ///
    /// Set flush against the measurement, as the rule above requires.
    /// 2026-09-06 (browser live-view plan-1, task 8): +528 B, all of it the
    /// new `runtime_manage` entry (`RuntimeManageArgs`'s `action`/`capability`
    /// fields plus the `RuntimeAction` enum's variant docs). The guard's own
    /// per-tool ledger names it as the only row that moved.
    ///
    /// 2026-09-05: +361 B, all of it `search` (2_050 -> 2_411): the
    /// `queries: Vec<String>` optional parameter and its doc lines
    /// (multi-query fan-out; mutually exclusive with `query`). Not read off a
    /// diff — the guard's own per-tool ledger names `search` as the only row
    /// that moved. Against the three questions: (1) the parameter's
    /// existence, shape and exclusivity with `query` are runtime facts the
    /// schema is the only carrier of; (2) unguessable — nothing else on the
    /// tool face says several questions can ride one call; (3) `search` owns
    /// the web-search surface, and its prose/schema pinning guard covers the
    /// new field. The single-query path's schema bytes are unchanged;
    /// trimming the new doc lines would ship an array parameter the model
    /// cannot tell from `query`.
    ///
    /// 2026-09-06 merge: both deltas stack on the 104_302 base, so the
    /// ceiling is 104_302 + 528 + 361 = 105_191; re-measured on macOS after
    /// the merge (the guard prints the total if this drifts).
    ///
    /// 2026-09-24 (`al` CLI rename): 105_191 -> 105_198 B (+7). The guard's own
    /// per-tool ledger names `hooks_manage` (2_219 -> 2_226) as the only row
    /// that moved: the `command` field doc named `aleph hooks test`, a
    /// server-only command, and now names `aleph-server hooks test`.
    ///
    /// 2026-09-25 (context-slim round, B1): 105_198 -> 105_167 B (-31), all of
    /// it `ctx_search` (579 -> 548): a `queries` array joined `query` and
    /// `limit`, and the argument docs shrank because the sentences they carried
    /// moved to the DESCRIPTION the tool owns. Read off this guard's own ledger
    /// (the `ctx_search` row zeroed, the ceiling lowered by its old value);
    /// `ctx_search` was the only row that moved.
    ///
    /// 2026-09-26 (context-slim round, B4): 105_167 -> 104_422 B (-745), all of
    /// it `web_fetch` (1_536 -> 791): the `prompt` argument's doc carried a
    /// design rationale into the schema; it now says only what the model does
    /// with it (fetch by intent), and the rationale is a `//` comment. Read off
    /// this guard's own ledger (the `web_fetch` row zeroed, the ceiling lowered
    /// by its old value); `web_fetch` was the only row that moved.
    ///
    /// 2026-09-28 (plugin-scope round, P4.18): 105_191 -> 105_123 B (-68),
    /// all of it `hooks_manage` (2_219 -> 2_151). The round had first grown
    /// it to 2_304 without anyone running this guard: `3d21be979` +7
    /// (`aleph hooks test` -> `aleph-server hooks test` in `command`'s doc)
    /// and `3c111de88` +78 (`matcher`'s subject semantics). How each number
    /// was obtained, since they were not all obtained the same way: 2_219
    /// (base) and 2_304 (at `b7fa15f4e`) are this guard's own readings; the
    /// 2_226 after `3d21be979` is a mirror of the args struct at that commit,
    /// measured with this guard's expression and calibrated against both of
    /// those readings - the guard was never run at that commit; `df928dfe0`
    /// and `67fde2a25` are 0 by construction (their diffs touch no doc on a
    /// schema type), not measured; 2_151 is this guard's reading after the
    /// trim.
    /// Paid back by trimming, not by raising: `command` no longer repeats
    /// the approval spelling the DESCRIPTION already carries (one copy fewer
    /// to keep in step - the rename had to edit both), `only_unreachable`
    /// no longer tells the model when to use it, and `action` drops "What to
    /// do.". The `events` variant now names the `matcher_subject` it reports
    /// rather than the retired `supports_matcher` (+9 of the -153).
    ///
    /// 2026-09-28 (merge plugin-scope-round into main): branch's -68
    /// (hooks_manage) and main's -31 (ctx_search) + -745 (web_fetch) all
    /// landed; 105_191 - 68 - 31 - 745 = 104_347, verified against the
    /// guard's own ledger below.
    ///
    /// 2026-10-01 (Context Fabric T2): +996 for the new `session_decompress`
    /// schema. A new always-on tool, not drift in an existing one — every
    /// other row in the refreshed table is unchanged, so the delta is wholly
    /// attributed. The DESCRIPTION carries the routing contract (vs
    /// recall_events / ctx_search / session_search), which is where this
    /// design keeps its intelligence; trimming it would buy bytes with
    /// misrouted calls.
    /// 2026-10-15 (offline telephone lifecycle tools): +1,225 B for five
    /// always-on schemas — initiate_call 288, call_status 278, cancel_output
    /// 275, answer_call 194, and hangup 190. The guard's measured total was
    /// 107,406 B across 60 tools; the refreshed table below was copied from
    /// that same run so the ceiling and per-tool ledger remained one fact.
    ///
    /// 2026-10-21 (refresh after the routing removal): 107,406 -> 103,865 B
    /// (-3,541) across 60 tools. Four rows had moved without the ledger
    /// following, in BOTH directions at once — which is precisely the
    /// failure the "one measurement, two halves" rule below exists to make
    /// impossible:
    /// * `moa` was deleted with the semantic-routing removal (2026-10-19)
    ///   and its 2,871 B row stayed in the table, while the ceiling kept the
    ///   number that included it;
    /// * `context_plugin` was registered with the context fabric
    ///   (2026-10-20) and never got a row at all;
    /// * `desktop` -2, `plugin_manage` -684 and `self_config` -622 moved on
    ///   their own, with no entry recording the move.
    ///
    /// Arithmetic: 107,406 - 2,871 + 638 - 2 - 684 - 622 = 103,865. The
    /// refreshed table below is copied from one run of this guard's own
    /// measurement (the same `unconditional_registry_map()` and the same
    /// `schema.to_string().len()` the guard sums), so the ceiling and the
    /// per-tool ledger are one fact again.
    ///
    /// 2026-11-01 (measured, lowered from 103_865): 104,093 -> 103,437 B
    /// (-656) across 59 tools. The measurement was already over the ceiling
    /// when this round started, and the delta had two independent causes
    /// that a total alone could not separate:
    /// * `local_voice` 332 -> 0 — its registration now gates on the live
    ///   Config handle its handler reads, the same rule the sibling
    ///   `config_audit` tool follows, so the unconditional map no longer
    ///   reaches it at all. Its row is gone from the table below rather
    ///   than zeroed: the table records what this measurement SAW, and
    ///   this measurement no longer sees the tool. Its production wiring
    ///   is pinned by `local_voice_registers_with_a_schema_when_the_config_handle_is_live`
    ///   in `builder/optional_tools.rs`.
    /// * `bash` 2,230 -> 2,182 and `code_exec` 2,128 -> 2,080 (-48 each) —
    ///   the `timeout_seconds` doc comment carried a second paragraph
    ///   explaining the serde/schemars alias interaction. Schemars renders
    ///   a doc comment into the parameter schema's `description`, so that
    ///   paragraph shipped to the model on every request while explaining
    ///   a Rust-side detail no model can act on. It is now a plain `//`
    ///   comment beside the field, which the schema does not render —
    ///   the same cut the 2026-08-28 round made for `loop_graph`.
    ///
    /// Arithmetic: 104,093 - 656 = 103,437. The ceiling is set flush
    /// against the measurement, not above it: headroom is not bookkeeping,
    /// it is a pre-authorised allowance the next author spends without an
    /// edit here.
    ///
    /// 2026-11-21 (severed-wire audit, executor slice): 103_437 -> 103_671 B
    /// (+234) for `skill_list`, whose schema declared no arguments at all
    /// (47 B) while its handler reads a `filter` keyword (281 B). The new
    /// schema is `schemars`-derived from `ListSkillsArgs`, the same shape the
    /// sibling `skill_read` registration uses, so the model can express the
    /// filter the handler has always honoured. Only that one row moved: every
    /// other row in the table below is the measurement it was.
    ///
    /// 2026-11-27: measured 104_185 B. The optional `ask_user` preview grows
    /// its schema by 102 B. Existing changes account for the remaining 412 B
    /// (`bash` +249, `session_decompress` +105, `artifact_publish` +76,
    /// `desktop` -18).
    // 2026-12-14: the runtime now registers project_manage (+768 measured bytes).
    // Contribution's six tagged variants measured 1,832 bytes with schemars 1.2.3.
    // 67 registered tools. Before surfaces: 112,769 B (workspace_document +5,138 B,
    // twelve other tools net -1,826 B). Surface schemas add 4,028 B to workspace_document.
    // Explicit same-source revision refresh adds 209 B to workspace_document.
    // worktree_manage adds 4,822 measured bytes for the shared typed commands.
    // 2026-12-26: the merged worktree lifecycle and review commands add 1,823 B.
    // Context tools save 402 B net and list_models saves 11 B. Even a stronger
    // model needs each action's distinct field names and required parameters.
    // These are wire contracts owned by the respective tools, with no examples
    // or strategy added. Total measured across 69 tools: +1,410 B.
    const REGISTRY_SCHEMA_CEILING_BYTES: usize = 123_238;

    /// That same measurement, decomposed per tool.
    ///
    /// A scalar ceiling cannot say WHICH tool grew, so every entry above had
    /// to attribute its delta by reading a diff. Reading is not measuring, and
    /// a total is satisfiable by two errors that cancel — so the scalar can be
    /// exactly right while the roster is wrong in both directions at once.
    /// That is not hypothetical here; see the 2026-08-29 correction above.
    ///
    /// Deliberately NOT asserted entry by entry. The ceiling exists to allow
    /// drift beneath it, and a guard that demanded an edit for every byte
    /// would be turned off within a month. Two things are asserted instead:
    ///
    /// * the table SUMS to the ceiling — which is the machine-checked form of
    ///   the "set flush against the measurement, not above it" rule the doc
    ///   above states in prose, and which fails if either half is refreshed
    ///   without the other;
    /// * on a ceiling breach the failure message prints the per-tool delta
    ///   against this table, plus a paste-ready replacement for it. That is
    ///   the point: the next author's attribution is a measurement they are
    ///   handed at the moment they need it, instead of an archaeology dig
    ///   through two worktree rebuilds — which is what it took to find out
    ///   that the last one was wrong.
    ///
    /// Refresh it in the same edit that raises the ceiling, from the message.
    /// Do not hand-edit single rows: a row you did not measure is the thing
    /// this table exists to stop.
    const REGISTRY_SCHEMA_BASELINE: &[(&str, usize)] = &[
        ("agent_identity", 978),
        ("answer_call", 194),
        ("artifact_publish", 1137),
        ("ask_user", 2780),
        ("automation", 837),
        ("bash", 2080),
        ("call_status", 278),
        ("cancel_output", 275),
        ("channel_directory", 627),
        ("channel_message", 2376),
        ("channel_outbox", 1519),
        ("channel_pairing", 743),
        ("code_check", 837),
        ("code_exec", 2080),
        ("code_worker_apply", 311),
        ("code_worker_start", 859),
        ("code_worker_status", 209),
        ("codemode", 270),
        ("context_plugin", 981),
        ("context_status", 69),
        ("ctx_search", 373),
        ("desktop", 16617),
        ("file_edit", 2480),
        ("file_ops", 2989),
        ("file_read", 594),
        ("file_write", 697),
        ("find", 840),
        ("goal", 4985),
        ("grep", 1545),
        ("hangup", 190),
        ("heartbeat_report", 764),
        ("hooks_manage", 2151),
        ("initiate_call", 288),
        ("list_models", 586),
        ("loop", 3105),
        ("loop_graph", 8235),
        ("media", 1045),
        ("media_send", 946),
        ("node_file", 896),
        ("node_invoke", 825),
        ("node_invoke_many", 960),
        ("node_list", 410),
        ("node_manage", 463),
        ("pdf_generate", 2310),
        ("permission", 833),
        ("pim", 2801),
        ("plugin_manage", 2431),
        ("project_manage", 768),
        ("read_config_guide", 854),
        ("recall_events", 553),
        ("remember", 1907),
        ("research_contribute", 1832),
        ("runtime_manage", 528),
        ("scratchpad", 3964),
        ("search", 2411),
        ("self_config", 2931),
        ("self_manage", 328),
        ("session_decompress", 462),
        ("session_list", 931),
        ("session_send", 827),
        ("shell_access", 521),
        ("skill_list", 281),
        ("skill_read", 563),
        ("strategy", 2322),
        ("system", 1256),
        ("voice_mode_set", 717),
        ("web_fetch", 791),
        ("workspace_document", 12047),
        ("worktree_manage", 6645),
    ];

    /// The tool map with nothing wired — the deterministic half of what the
    /// constructor builds.
    ///
    /// Calls the same two registration functions the constructor does, in the
    /// same order, so the schemas measured are byte-for-byte the ones
    /// `get_tool_schema` would hand `agent_init`. Re-deriving them from
    /// `schemars` here instead would measure a second opinion about what ships.
    fn unconditional_registry_map(
    ) -> std::collections::HashMap<String, crate::tool_metadata::UnifiedTool> {
        let mut tools = std::collections::HashMap::new();
        crate::executor::builtin_registry::BuiltinToolRegistry::register_core_tools(&mut tools);
        crate::executor::builtin_registry::BuiltinToolRegistry::register_optional_tools(
            &mut tools,
            &None,
            &None,
            &None,
            &None,
            &None,
            &None,
            &crate::executor::builtin_registry::BuiltinToolConfig::default(),
            &None,
            &None,
            &None,
        );
        tools
    }

    #[test]
    fn view_tool_contract_discovery_has_actual_schema_and_description() {
        let map = unconditional_registry_map();
        for (tool, keys) in [
            ("context_status", &["fold_id"][..]),
            ("session_decompress", &["source", "depth"][..]),
            ("ctx_search", &["source", "queries"][..]),
        ] {
            let def = map.get(tool).unwrap();
            let schema = def.parameters_schema.as_ref().unwrap();
            for key in keys {
                assert!(schema["properties"].get(*key).is_some(), "{tool}: {schema}");
            }
            assert!(create_tool_boxed(tool, None).is_some());
            let descriptions = BUILTIN_TOOL_DEFINITIONS
                .iter()
                .filter(|d| d.name == tool)
                .collect::<Vec<_>>();
            assert_eq!(descriptions.len(), 1);
            assert_eq!(descriptions[0].description, def.description);
        }
    }

    #[test]
    fn production_memory_registration_preserves_its_resource_dependency() {
        let map = unconditional_registry_map();
        let remember = map
            .get("remember")
            .expect("production remember declaration");
        assert_eq!(
            remember.services,
            vec![aleph_slot_api::capability::Service {
                relation: aleph_slot_api::capability::ServiceRelation::Requires,
                target: aleph_slot_api::capability::CapabilityId {
                    namespace: "aleph/resources".into(),
                    name: "memory.runtime".into(),
                },
            }],
        );
        assert!(map
            .get("file_read")
            .expect("file reader declaration")
            .services
            .is_empty());
    }

    #[test]
    fn registry_schema_budget_with_application_publication() {
        // The nine-action tool must fit within the actual pre-compaction total
        // measured at e813f7b21d, independently of the historical ceiling below.
        let map = unconditional_registry_map();
        let workspace = map["workspace_document"]
            .parameters_schema
            .as_ref()
            .unwrap();
        let actions = workspace["oneOf"].as_array().unwrap();
        assert_eq!(actions.len(), 9);
        assert!(actions
            .iter()
            .any(|branch| branch["properties"]["action"]["const"] == "publish_application"));
        let schemas = map
            .values()
            .filter_map(|tool| tool.parameters_schema.as_ref());
        let (count, total) = schemas.fold((0, 0), |(count, bytes), schema| {
            (count + 1, bytes + schema.to_string().len())
        });
        assert_eq!(count, 69);
        assert!(
            total <= 123_176,
            "registry with publication: {total} bytes across {count} tools"
        );
    }

    #[test]
    fn registry_schema_bytes_ratchet() {
        let map = unconditional_registry_map();
        let mut sizes: Vec<(&str, usize)> = map
            .iter()
            .filter_map(|(name, tool)| {
                tool.parameters_schema
                    .as_ref()
                    .map(|schema| (name.as_str(), schema.to_string().len()))
            })
            .collect();
        let total: usize = sizes.iter().map(|(_, len)| len).sum();
        sizes.sort_by_key(|(name, len)| (std::cmp::Reverse(*len), *name));
        let largest: Vec<(&str, usize)> = sizes.iter().take(5).copied().collect();

        // The table and the ceiling are two halves of ONE measurement. Refresh
        // either alone and this fires — which is the whole reason the table can
        // be trusted as the thing the delta below is computed against.
        let baseline_total: usize = REGISTRY_SCHEMA_BASELINE.iter().map(|(_, n)| n).sum();
        assert_eq!(
            baseline_total, REGISTRY_SCHEMA_CEILING_BYTES,
            "REGISTRY_SCHEMA_BASELINE sums to {baseline_total} B but the ceiling is \
             {REGISTRY_SCHEMA_CEILING_BYTES} B. They record the same measurement, so one of \
             them was edited without the other — and until they agree, the per-tool \
             attribution this guard prints is against a table nobody measured."
        );

        eprintln!(
            "registry schema measurement: total={total}, tools={}",
            sizes.len()
        );
        if total > REGISTRY_SCHEMA_CEILING_BYTES {
            let base: std::collections::BTreeMap<&str, usize> =
                REGISTRY_SCHEMA_BASELINE.iter().copied().collect();
            let now: std::collections::BTreeMap<&str, usize> = sizes.iter().copied().collect();

            // Every tool that moved, biggest absolute move first — including
            // the ones that moved DOWN. A shrink is exactly what hid the last
            // wrong attribution: the tool that was blamed is the tool that got
            // smaller, and only a signed per-tool list shows that.
            let mut moved: Vec<(&str, i64, i64)> = base
                .keys()
                .chain(now.keys())
                .copied()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .filter_map(|name| {
                    let (was, is) = (
                        base.get(name).copied().unwrap_or(0) as i64,
                        now.get(name).copied().unwrap_or(0) as i64,
                    );
                    (was != is).then_some((name, was, is))
                })
                .collect();
            moved.sort_by(|a, b| {
                let (da, db) = ((a.2 - a.1).abs(), (b.2 - b.1).abs());
                db.cmp(&da).then_with(|| a.0.cmp(b.0))
            });
            let ledger: String = moved
                .iter()
                .map(|(name, was, is)| {
                    format!("\n    {name:<28} {was:>7} -> {is:>7} ({:+})", is - was)
                })
                .collect();

            // Paste-ready: the replacement table, so refreshing the baseline is
            // a copy rather than a second opinion about what was measured.
            let refreshed: String = {
                let mut rows: Vec<(&str, usize)> = sizes.clone();
                rows.sort();
                rows.iter()
                    .map(|(name, len)| format!("\n        ({:?}, {len}),", name))
                    .collect()
            };

            panic!(
                "registry tool schemas total {total} B across {} tools, over the ceiling of \
                 {REGISTRY_SCHEMA_CEILING_BYTES} B. Largest: {largest:?}.\n\
                 \nA `#[schemars(description = ...)]` on an argument costs exactly what a \
                 sentence in the tool's DESCRIPTION costs, and unlike a description it is easy \
                 to add without noticing — a doc comment on a nested enum variant lands in the \
                 schema too, which is how the last +769 B arrived from a commit whose diff was \
                 nothing but prose. Answer the three questions documented on \
                 CATALOG_DESCRIPTION_CEILING_BYTES before raising it, and attribute the delta \
                 to the tools below rather than to whichever change you remember.\n\
                 \nMoved since the baseline:{ledger}\n\
                 \nRefreshed REGISTRY_SCHEMA_BASELINE (paste whole, with the new ceiling \
                 {total}):{refreshed}",
                sizes.len()
            );
        }

        // A ceiling over an empty measurement is not a ceiling — the same
        // non-vacuity every other ratchet in this module asserts. If the two
        // registration calls above ever stop populating the map, this must fail
        // loudly rather than certify zero bytes as a clean bill of health.
        assert!(
            total > 10_000,
            "registry schemas measured only {total} B across {} tools — the guard is no longer \
             reading the map it exists to bound",
            sizes.len()
        );
    }

    /// The tools whose schema this module cannot reach without wiring a
    /// dependency, pinned so the residue cannot grow in silence.
    ///
    /// A guard that measured the reachable schemas and said nothing about the
    /// rest would be handing out the same clean bill of health that let three
    /// registration shapes ship unmeasured. This one names them.
    ///
    /// A ratchet, not an equality: shrinking the list is good and needs no
    /// ceremony, growing it means a new tool ships a schema nothing bounds and
    /// should cost a deliberate edit here. Lower the number when you improve
    /// it, or the slack left behind is room for the next one to slip back in.
    ///
    /// 2026-08-11: 125. Most are conditionally registered (memory, browser,
    /// desktop AX, teams/tasks, hub, cron/heartbeat, generation), so in a wired
    /// deployment they DO carry schemas — the residue is a statement about what
    /// a deterministic test can reach, not about what production sends. That is
    /// exactly why it is written down instead of implied.
    ///
    /// 2026-08-16: 129 (executor audit). +4: the three generation tools
    /// (`audio_generate` / `video_generate` / `speech_generate`) and the ACP
    /// session-control surface now appear in `REGISTRY_ONLY_DESCRIPTIONS` so
    /// their description bytes are measured; they remain missing schemas in
    /// the unconditional map because their registration gates on a live
    /// dependency (generation registry, ACP manager). The channel and voice
    /// tools (`channel_directory` / `channel_message` / `channel_outbox` /
    /// `voice_mode_set`) are registered unconditionally and DO carry schemas —
    /// the schema path was already honest for them; only the description
    /// measurement was blind. (`local_voice` was in that group then; it left
    /// it on 2026-11-01, below.)
    ///
    /// 2026-08-17: 130 (+1: `canvas`, whose registration gates on the
    /// gateway's `CanvasStore` — in a wired deployment it carries a schema;
    /// the deterministic map cannot reach it, same class as the generation
    /// tools above).
    ///
    /// 2026-08-25: 131 (+1: `project_manage`. It is catalogued and dispatched
    /// from `execute_tool`, but deliberately has **no** `create_tool_boxed`
    /// arm: the tool takes an optional `SecurityStore` and `GatewayEventBus`
    /// that live on the registry's injection cells, unreachable from a
    /// name-only constructor, so an instance built there would silently skip
    /// org-admin escalation and announce nothing — the same reason `canvas`
    /// refuses to open its own store above. The deterministic map therefore
    /// has no instance to ask for a schema. In a wired deployment the tool
    /// does carry one.)
    ///
    /// 2026-09-02: 132 (+1: a retired terminal entry
    /// fix round). This test was already red the moment `terminal` was
    /// added to `BUILTIN_TOOL_DEFINITIONS` (`ab30a9f1c`) — missed there for
    /// the same reason F0 (`CATALOG_DESCRIPTION_CEILING_BYTES`) was: the
    /// task's own verification ran name-filtered subsets, never this whole
    /// `--lib` suite. Same class as `doctor` / `select_model` /
    /// `gateway_route` / `google_meet`, already counted in an earlier round
    /// of this pin above: all five register their schema through the
    /// unconditional `extra_defs` back-fill in
    /// `builder/constructor/mod.rs`, which `unconditional_registry_map()`
    /// here does not call (it calls only `register_core_tools` and
    /// `register_optional_tools`) — a real gap in what THIS deterministic
    /// test can reach, not in production: `extra_defs` is unconditional, so
    /// in a running server `get_tool_schema("terminal")` returns `Some`
    /// (pinned separately by `terminal_wiring_tests::terminal_registers_its_schema`
    /// in `builder/tests.rs`). Unlike the schema-bytes ratchet this residue
    /// feeds, `terminal`'s DESCRIPTION bytes are NOT blind here: the
    /// catalog-description ceiling sums `BUILTIN_TOOL_DEFINITIONS` directly,
    /// independent of `unconditional_registry_map()`, and already counts it
    /// (see `CATALOG_DESCRIPTION_CEILING_BYTES`'s own 2026-09-02 entry).
    ///
    /// 2026-09-28: 132 -> 133 for `browser_record` (C2) — class (b), like
    /// every other `browser_*` tool already counted here: its schema
    /// registers through the browser tool loop in
    /// `builder/constructor/mod.rs`, which needs the live `ProfileManager`
    /// wiring (`BuiltinToolRegistry::with_config`) and is therefore outside
    /// what `unconditional_registry_map()` can build. The production wiring
    /// is pinned by the dispatch census in `dispatchable.rs` plus the
    /// catalog/group/dispatch registrations the C2 Task 3 ledger lists.
    ///
    /// 2026-10-06: 134 -> 133: retired legacy terminal has no executor row;
    /// canonical observations are measured separately from their registry.
    ///
    /// 2026-10-07: 133 -> 134 for `browser_companion` (#48) — class (b), same
    /// shape as the other browser tools: it is built by the registry
    /// constructor from the live `ProfileManager`, sandbox and producer, so
    /// its schema is not in the session-less map; production wiring is pinned
    /// by the `browser_companion` entries in `definitions.rs`, `groups.rs`,
    /// `tool_registry_impl.rs` and the approval-wiring census.
    ///
    /// 2026-10-01: 133 -> 134 for `browser_qa` (C3) — class (b), same shape
    /// as `browser_record`: the schema registers through the same browser
    /// tool loop, and the production wiring is pinned by the same
    /// `dispatchable.rs` census plus the nine-site registration ledger the
    /// C3 plan's Global Constraints enumerate.
    ///
    /// 2026-11-01: 134 -> 135 for `local_voice` — class (b), same shape as
    /// the browser tools above: its handler reads the live Config handle, so
    /// its registration now gates on that handle being present (the same
    /// rule the sibling `config_audit` tool already followed) and the
    /// unconditional map cannot reach it. The production wiring is pinned by
    /// `local_voice_registers_with_a_schema_when_the_config_handle_is_live`
    /// in `builder/optional_tools.rs`, which asserts the schema IS present
    /// once the handle is wired — the class (b) fact that this count alone
    /// cannot show.
    ///
    /// 2026-11-02: 135 -> 138 for `memory_runtime_status`,
    /// `memory_runtime_start`, and `memory_runtime_stop` — class (b): they
    /// require the canonical runtime source. The live registry lifecycle test
    /// `registered_runtime_controls_work_while_memory_is_off` verifies their
    /// real schemas, dispatch, and absence of Memory admission dependencies;
    /// `flag_user_correction_and_governance_metrics_require_the_runtime`
    /// verifies that legacy storage alone cannot register them.
    ///
    /// 2026-11-21: 138 -> 141 for `team_task_control`, `task_exit_journal`
    /// and `capability_projection_diagnostics` — class (b), same shape as the
    /// tools above: the registry constructor registers all three (the first
    /// two through a constructor-direct insert, the third through the
    /// enablement-gated diagnostics path), so the unconditionally-built
    /// registry map cannot reach them. Their production wiring is pinned by
    /// the `dispatchable.rs` census and by
    /// `every_accounted_tool_appears_in_some_group`.
    ///
    /// 2026-12-14: 141 -> 140. project_manage now has an unconditional schema.
    #[test]
    fn tools_without_an_unconditional_schema_are_pinned() {
        use crate::executor::builtin_registry::{BuiltinToolConfig, BuiltinToolRegistry};
        use crate::tasks::coordination::store::SqliteCoordTaskStore;
        let mut map = unconditional_registry_map();
        // Measure the production Tasks-dependent schema separately from the unconditional budget.
        let mut config = BuiltinToolConfig::default();
        let mut tools = std::collections::HashMap::new();
        BuiltinToolRegistry::build_coord_team_tools(&config, &mut tools, "main");
        assert!(!tools.contains_key("swarm"));
        config.coord_task_store = Some(std::sync::Arc::new(SqliteCoordTaskStore::new(
            rusqlite::Connection::open_in_memory().unwrap(),
        )));
        BuiltinToolRegistry::build_coord_team_tools(&config, &mut tools, "main");
        let swarm = tools.remove("swarm").expect("Tasks registers Swarm");
        assert_eq!(
            swarm.parameters_schema.as_ref().unwrap(),
            &serde_json::json!({
                "type": "object",
                "properties": {"goal": {"type": "string"}, "team_id": {"type": "string"}},
                "required": ["goal"],
                "additionalProperties": false
            })
        );
        assert!(map.insert("swarm".into(), swarm).is_none());
        let delegation = crate::tasks::pr_delegation::bootstrap::registered_tool_for_test();
        let schema = delegation.parameters_schema.as_ref().unwrap();
        let actions: Vec<_> = schema["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|op| op["properties"]["action"]["const"].as_str().unwrap())
            .collect();
        assert_eq!(actions, ["draft", "get"]);
        assert!(map.insert("pr_delegation".into(), delegation).is_none());
        let mut missing: Vec<&str> = BUILTIN_TOOL_DEFINITIONS
            .iter()
            .map(|def| def.name)
            .chain(REGISTRY_ONLY_DESCRIPTIONS.iter().map(|(name, _)| *name))
            .filter(|name| {
                map.get(*name)
                    .is_none_or(|tool| tool.parameters_schema.is_none())
            })
            .collect();
        missing.sort_unstable();
        missing.dedup();

        assert!(
            missing.len() <= 140,
            "{} tools have no schema in the unconditionally-built registry map, up from the 140 \
             recorded here, so `registry_schema_bytes_ratchet` does not bound them. Three ways in, \
             and they are not equally fine. (a) The tool ships with no parameters at all — free, \
             and fine. (b) It registers only once a dependency is live, so its schema is unmeasured \
             — not fine, just not cheap to fix. (c) It registers UNCONDITIONALLY through the \
             `extra_defs` back-fill in `builder/constructor/mod.rs`, which `unconditional_registry_map()` \
             here does not call — the schema does ship in every deployment and this test simply \
             cannot see it, so the residue is this test's blind spot rather than a production gap. \
             Five tools are in (c) as of 2026-09-02; if yours is one, pin the production fact with \
             its own wiring test \
             before raising this number. Raise this pin deliberately: {missing:?}",
            missing.len()
        );
    }

    /// Every tool the MCP bridge installs is measured.
    ///
    /// The fourth shape's witness is `mcp/tool_bridge.rs`'s own name consts:
    /// registering a bridge tool means declaring one, and `reconcile_capability_tools` keys
    /// every install off it. Compared by VALUE, not by identifier — the table
    /// references those same consts, so a rename that touched only one side
    /// would otherwise leave both agreeing on a name the wire never sees.
    ///
    /// Fails BY NAME in both directions, like its three siblings: a seventh
    /// bridge tool is named as unaccounted, and an entry whose const has gone
    /// away is named as stale (it would keep charging the ceilings for bytes
    /// nobody sends).
    #[test]
    fn every_bridge_tool_is_accounted() {
        // CRLF-safe, and the separator is not line-anchored — see the same note
        // on `every_registered_core_tool_is_accounted`.
        let src = include_str!("../../mcp/tool_bridge.rs").replace('\r', "");

        const MARKER: &str = "_TOOL: &str = ";
        let declarations = src
            .lines()
            .filter(|l| l.trim_start().starts_with("pub(crate) const") && l.contains(MARKER))
            .count();

        let registered: Vec<&str> = src
            .lines()
            .filter(|l| l.trim_start().starts_with("pub(crate) const"))
            .filter_map(|l| l.split_once(MARKER))
            .filter_map(|(_, rest)| rest.trim().strip_prefix('"'))
            .filter_map(|rest| rest.split('"').next())
            .collect();

        // Non-vacuity in both directions. A const whose value the scan cannot
        // read (say it is spelled `= SomeTool::NAME` one day) must fail here
        // rather than drop quietly out of the census — an unreadable
        // registration is not an absent one.
        assert_eq!(
            registered.len(),
            declarations,
            "read {} names from {declarations} `{MARKER}` declarations in mcp/tool_bridge.rs — \
             a declaration this scan cannot parse is a tool it cannot hold to account, so the \
             checks below prove nothing. Found: {registered:?}",
            registered.len()
        );
        assert!(
            !registered.is_empty(),
            "no bridge tool names found in mcp/tool_bridge.rs — the scan is looking at the \
             wrong shape, and an empty census cannot fail"
        );

        let unaccounted: Vec<&str> = registered
            .iter()
            .copied()
            .filter(|name| !BRIDGE_TOOL_DESCRIPTIONS.iter().any(|(n, ..)| n == name))
            .collect();
        assert!(
            unaccounted.is_empty(),
            "these tools are installed into the MCP tool registry by tool_bridge.rs but appear \
             in no measured table. `run_loop` snapshots that registry into every request, so \
             their description — and their schema, since five of the six are in \
             `default_core_tools()` and never collapse — ship unbounded whenever their \
             capability gate is open. Add each to BRIDGE_TOOL_DESCRIPTIONS by direct const/fn \
             reference (never a literal), then re-measure both ceilings: {unaccounted:?}"
        );

        let stale: Vec<&str> = BRIDGE_TOOL_DESCRIPTIONS
            .iter()
            .map(|(name, ..)| *name)
            .filter(|name| !registered.contains(name))
            .collect();
        assert!(
            stale.is_empty(),
            "these entries in BRIDGE_TOOL_DESCRIPTIONS no longer correspond to a name const in \
             tool_bridge.rs — they charge the ceilings for bytes that no longer ship, which \
             leaves room for real growth to slip under: {stale:?}"
        );

        let doubled: Vec<&str> = BRIDGE_TOOL_DESCRIPTIONS
            .iter()
            .map(|(name, ..)| *name)
            .filter(|name| {
                BUILTIN_TOOL_DEFINITIONS.iter().any(|d| d.name == *name)
                    || REGISTRY_ONLY_DESCRIPTIONS.iter().any(|(n, _)| n == name)
                    || INJECTED_TOOL_DESCRIPTIONS.iter().any(|(n, ..)| n == name)
            })
            .collect();
        assert!(
            doubled.is_empty(),
            "these tools are in BRIDGE_TOOL_DESCRIPTIONS and also in another measured table, \
             so the ratchet counts them twice and both ceilings are that much looser than they \
             read: {doubled:?}"
        );
    }

    /// Every tool the core registry registers is measured by the ratchet.
    ///
    /// This has to read the source. At runtime a registry-only tool and a
    /// catalogued one are indistinguishable — both are just entries in the
    /// `unified_tools()` map — so nothing observable says "these bytes are
    /// outside the ceiling". The registration site is the only witness.
    ///
    /// The ratchet covers THREE registration shapes, all of which populate
    /// the same `unified_tools()` map the model sees:
    /// 1. `reg(tools, "name", …)` in `builder/core_tools.rs` — always-on core.
    /// 2. `reg(tools, "name", …)` in `builder/optional_tools.rs` —
    ///    conditional registrations (gated on a live dependency).
    /// 3. `tools.insert("name".to_string(), ut)` in
    ///    `builder/constructor/*.rs` — direct inserts, used when the
    ///    registration is unconditional but the description comes from a
    ///    `.definition()` call (e.g. `acp_session_control`).
    ///
    /// Until this round the ratchet only read shape (1). Shapes (2) and (3)
    /// were structurally blind — exactly how `audio_generate`,
    /// `video_generate`, `speech_generate`, `channel_directory`,
    /// `channel_message`, `channel_outbox`, `voice_mode_set`, `local_voice`,
    /// and `acp_session_control` shipped their descriptions on every request
    /// with no byte-budget guard. Adding any of the three shapes without
    /// listing it in `REGISTRY_ONLY_DESCRIPTIONS` now fails by name; an
    /// entry that no longer corresponds to a registration fails the other
    /// way (it would otherwise keep charging the ceiling for bytes nobody
    /// sends). A name in BOTH `BUILTIN_TOOL_DEFINITIONS` and
    /// `REGISTRY_ONLY_DESCRIPTIONS` is also a failure — the ratchet would
    /// count it twice.
    #[test]
    fn every_registered_core_tool_is_accounted() {
        // Shape 1: `reg(tools, "name", …)` in core_tools.rs.
        let core_src = include_str!("builder/core_tools.rs").replace('\r', "");
        // Shape 2: `reg(tools, "name", …)` in optional_tools.rs.
        let opt_src = include_str!("builder/optional_tools.rs").replace('\r', "");

        use crate::{builtin_tools::shell_access::ShellAccessTool, capability::code_workers};

        let registration = regex::Regex::new(r"(?m)^\s*reg\(\s*tools,\s*([^,\n]+),").unwrap();
        let registered_name = |expr: &str| {
            if let Some(literal) = expr.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                return literal.to_owned();
            }
            match expr {
                "crate::capability::codemode::NAME" => crate::capability::codemode::NAME,
                "workers::START" => code_workers::START,
                "workers::STATUS" => code_workers::STATUS,
                "workers::APPLY" => code_workers::APPLY,
                "ShellAccessTool::NAME" => ShellAccessTool::NAME,
                other => panic!("resolve registered tool name {other} in the description census"),
            }
            .to_owned()
        };
        let mut registered: Vec<String> = [&core_src, &opt_src]
            .into_iter()
            .flat_map(|src| registration.captures_iter(src))
            .map(|capture| registered_name(capture[1].trim()))
            .collect();
        // Shape 3: hardcoded `tools.insert("name".to_string(), ut)` calls in
        // the constructor files — `REG_INSERTED_NAMES` is the explicit
        // census of those sites (the reg-scanner misses them on purpose).
        // A new direct insert MUST add to that table; a name there that no
        // longer corresponds to a registration fails the stale check
        // below.
        registered.extend(REG_INSERTED_NAMES.iter().map(|s| (*s).to_string()));

        // Count registration openers independently of the name parser.
        let count_openers = |source: &str| {
            source
                .lines()
                .filter(|line| line.trim_start().starts_with("reg("))
                .count()
        };
        let core_openers = count_openers(&core_src);
        let opt_openers = count_openers(&opt_src);
        let total_openers = core_openers + opt_openers;
        assert_eq!(
            registered.len() - REG_INSERTED_NAMES.len(),
            total_openers,
            "the source scan matched {} names for {} `reg(` sites across core_tools.rs ({}) \
             and optional_tools.rs ({}) — it is no longer reading every registration, so \
             the checks below prove nothing",
            registered.len() - REG_INSERTED_NAMES.len(),
            total_openers,
            core_openers,
            opt_openers,
        );
        assert!(
            registered.len() > 30,
            "only {} registrations found across core_tools.rs + optional_tools.rs + the \
             constructor-direct census — the scan is looking at the wrong shape",
            registered.len()
        );

        let catalogued = |name: &str| BUILTIN_TOOL_DEFINITIONS.iter().any(|d| d.name == name);
        let accounted = |name: &str| REGISTRY_ONLY_DESCRIPTIONS.iter().any(|(n, _)| *n == name);

        let unaccounted: Vec<&str> = registered
            .iter()
            .map(String::as_str)
            .filter(|name| !catalogued(name) && !accounted(name))
            .collect();
        assert!(
            unaccounted.is_empty(),
            "these tools are registered (via `reg(` in core_tools.rs / optional_tools.rs, or \
             via a constructor-direct `tools.insert` listed in REG_INSERTED_NAMES) but \
             appear in neither BUILTIN_TOOL_DEFINITIONS nor REGISTRY_ONLY_DESCRIPTIONS. Their \
             descriptions still reach the model — agent_init completes the tool list from \
             the registry map — so they are spending per-request bytes that nothing \
             measures. Add each to REGISTRY_ONLY_DESCRIPTIONS by direct const reference \
             (never a literal), then re-measure the ceiling: {unaccounted:?}"
        );

        let stale: Vec<&str> = REGISTRY_ONLY_DESCRIPTIONS
            .iter()
            .map(|(name, _)| *name)
            .filter(|name| !registered.iter().any(|r| r == name))
            .collect();
        assert!(
            stale.is_empty(),
            "these entries in REGISTRY_ONLY_DESCRIPTIONS are no longer registered anywhere \
             the census reads (core_tools.rs + optional_tools.rs + the constructor-direct \
             `tools.insert` sites in REG_INSERTED_NAMES) — they charge the ceiling for bytes \
             that no longer ship, which leaves room for real growth to slip under it: {stale:?}"
        );

        let doubled: Vec<&str> = REGISTRY_ONLY_DESCRIPTIONS
            .iter()
            .map(|(name, _)| *name)
            .filter(|name| catalogued(name))
            .collect();
        assert!(
            doubled.is_empty(),
            "these tools are in BOTH BUILTIN_TOOL_DEFINITIONS and REGISTRY_ONLY_DESCRIPTIONS, \
             so the ratchet counts their description twice and the ceiling is that much \
             looser than it reads: {doubled:?}"
        );
    }

    #[test]
    fn strategy_tool_is_listed_in_a_group() {
        // The `strategy` builtin must be discoverable via the category groups
        // (same surface as goal/loop), or the LLM never sees it.
        let listed = crate::executor::builtin_registry::groups::TOOL_CATEGORIES
            .iter()
            .any(|cat| cat.tools.contains(&"strategy"));
        assert!(listed, "strategy tool must appear in a tool category group");
    }

    #[test]
    fn test_all_tools_defined() {
        let names: Vec<String> = BUILTIN_TOOL_DEFINITIONS
            .iter()
            .map(|d| d.name.to_string())
            .collect();

        // Verify core tools
        assert!(names.contains(&"search".to_string()));
        assert!(names.contains(&"web_fetch".to_string()));
        assert!(names.contains(&"file_ops".to_string()));
        assert!(names.contains(&"bash".to_string()));
        assert!(names.contains(&"code_exec".to_string()));
        assert!(names.contains(&"pdf_generate".to_string()));
        assert!(names.contains(&"image_generate".to_string()));
        assert!(names.contains(&"skill_list".to_string()));
        assert!(names.contains(&"read_config_guide".to_string()));
        assert!(names.contains(&"vault_store".to_string()));

        // Verify browser tools
        assert!(names.contains(&"browser_open".to_string()));
        assert!(names.contains(&"browser_companion".to_string()));
        assert!(names.contains(&"browser_click".to_string()));
        assert!(names.contains(&"browser_type".to_string()));
        assert!(names.contains(&"browser_screenshot".to_string()));
        assert!(names.contains(&"browser_snapshot".to_string()));
        assert!(names.contains(&"browser_navigate".to_string()));
        assert!(names.contains(&"browser_tabs".to_string()));
        assert!(names.contains(&"browser_select".to_string()));
        assert!(names.contains(&"browser_evaluate".to_string()));
        assert!(names.contains(&"browser_fill_form".to_string()));
        assert!(names.contains(&"browser_press_key".to_string()));
        assert!(names.contains(&"browser_wait_for".to_string()));
        assert!(names.contains(&"browser_exec".to_string()));
        assert!(names.contains(&"browser_console".to_string()));
        assert!(names.contains(&"browser_hover".to_string()));
        assert!(names.contains(&"browser_scroll".to_string()));
        assert!(names.contains(&"browser_pdf".to_string()));
        assert!(names.contains(&"browser_record".to_string()));
        assert!(names.contains(&"browser_qa".to_string()));
        assert!(names.contains(&"browser_network".to_string()));
        assert!(names.contains(&"browser_dialog".to_string()));
        assert!(names.contains(&"browser_profile".to_string()));
    }

    #[test]
    fn test_sessions_tools_defined() {
        let names: Vec<String> = BUILTIN_TOOL_DEFINITIONS
            .iter()
            .map(|d| d.name.to_string())
            .collect();

        // Verify sessions tools are defined when gateway feature is enabled
        assert!(names.contains(&"session_list".to_string()));
        assert!(names.contains(&"session_send".to_string()));
    }

    /// T-G4 / B4: a tool's per-result budget has one source — its
    /// `AlephTool::MAX_RESULT_TOKENS`, stamped on its registry entry — and no
    /// builtin declares one: every tool but the read family is gated at the
    /// default. Over every tool this registry builds:
    ///
    /// * **the budget in effect** is the default, or `None` for the read
    ///   family (a declaration that crept back in fails here);
    /// * **the declaration reaches the entry** — for every tool the factory
    ///   can construct, the entry carries exactly what the tool declares, so
    ///   a registration path that forgets to stamp it fails here.
    #[tokio::test]
    async fn result_budgets_come_from_declarations_and_default_everywhere() {
        // The read family is the one owner's answer (`is_read_family`), not a
        // second list of names here.
        fn expected(name: &str) -> Option<usize> {
            (!crate::tools::result_processing::is_read_family(name))
                .then_some(crate::tools::result_processing::DEFAULT_RESULT_BUDGET_TOKENS)
        }
        let map = unconditional_registry_map();
        assert!(
            map.len() > 20,
            "the census must see the registry: {}",
            map.len()
        );
        let mut constructed = 0usize;
        for (name, entry) in &map {
            assert_eq!(
                crate::tools::result_processing::resolve_result_budget_under(
                    name,
                    entry.max_result_tokens,
                    usize::MAX,
                ),
                expected(name),
                "{name}: the budget in effect is not the default"
            );
            if let Some(tool) = create_tool_boxed(name, None) {
                constructed += 1;
                assert_eq!(
                    entry.max_result_tokens,
                    tool.max_result_tokens(),
                    "{name}: the registry entry does not carry the tool's declaration"
                );
            }
        }
        assert!(
            constructed > 10,
            "the declaration half must actually run: {constructed}"
        );
        // The retired name table's `Grep | search_files` row had no owner: no registered
        // tool carries either name (builtins are lowercase `grep`; MCP names
        // are qualified `server__tool`), so it is recorded dead, not migrated.
        for dead in ["Grep", "search_files"] {
            assert!(
                !map.contains_key(dead),
                "{dead} is registered now — the retired 6_000 row needs an owner"
            );
        }
        // The read family is a registered tool, so the `None` half above ran.
        assert!(
            map.keys()
                .any(|name| crate::tools::result_processing::is_read_family(name)),
            "no registered tool is in the read family"
        );
        // The three that declared a larger budget until B4 no longer do.
        for name in ["web_fetch", "bash", "search"] {
            assert_eq!(map[name].max_result_tokens, None, "{name}");
        }
    }

    #[test]
    fn test_sessions_tools_require_config() {
        // Sessions tools require gateway_context (dynamic creation)
        assert!(create_tool_boxed("session_list", None).is_none());
        assert!(create_tool_boxed("session_send", None).is_none());
    }

    #[test]
    fn test_create_tool_boxed() {
        // Test creating basic tools without config
        assert!(create_tool_boxed("bash", None).is_some());
        assert!(create_tool_boxed("code_exec", None).is_some());
        assert!(create_tool_boxed("file_ops", None).is_some());

        // Test unknown tool
        assert!(create_tool_boxed("unknown", None).is_none());

        // Test tool requiring config (should return None without config)
        assert!(create_tool_boxed("image_generate", None).is_none());

        // Test browser tools (require the live wiring from the registry
        // constructor — see the browser_* arm above — so None here)
        assert!(create_tool_boxed("browser_open", None).is_none());
        assert!(create_tool_boxed("browser_companion", None).is_none());
        assert!(create_tool_boxed("browser_click", None).is_none());
        assert!(create_tool_boxed("browser_type", None).is_none());
        assert!(create_tool_boxed("browser_screenshot", None).is_none());
        assert!(create_tool_boxed("browser_snapshot", None).is_none());
        assert!(create_tool_boxed("browser_navigate", None).is_none());
        assert!(create_tool_boxed("browser_tabs", None).is_none());
        assert!(create_tool_boxed("browser_select", None).is_none());
        assert!(create_tool_boxed("browser_evaluate", None).is_none());
        assert!(create_tool_boxed("browser_fill_form", None).is_none());
        assert!(create_tool_boxed("browser_press_key", None).is_none());
        assert!(create_tool_boxed("browser_wait_for", None).is_none());
        assert!(create_tool_boxed("browser_exec", None).is_none());
        assert!(create_tool_boxed("browser_console", None).is_none());
        assert!(create_tool_boxed("browser_profile", None).is_none());
    }

    #[test]
    fn test_tool_definitions_consistency() {
        // Verify all definitions have non-empty names and descriptions
        for def in BUILTIN_TOOL_DEFINITIONS {
            assert!(!def.name.is_empty(), "Tool name cannot be empty");
            assert!(
                !def.description.is_empty(),
                "Tool description cannot be empty"
            );
        }
    }

    /// No tool DESCRIPTION may point the model at a JSON-RPC method.
    ///
    /// Descriptions ship to the model with the schema, and the model reads
    /// them as instructions. `tool_usage` told it that "removal goes through
    /// self_config (MCP), `plugins.uninstall`, or skill_manage" — two tools
    /// and one JSON-RPC method it has no way to call. That is the same defect
    /// class as the `delegate` / `subagent` bug in
    /// `agents/subagent_tool/mod.rs`, and the guard written for that one
    /// (`every_tool_the_catalog_names_is_a_real_tool`) resolves only
    /// *backticked* names inside AgentCatalogLayer's sentence, so it was
    /// structurally blind to a bare name in a tool DESCRIPTION — the class
    /// recurred in a shape the census did not recognise.
    ///
    /// The method list is read from `gateway/method_census.rs` rather than
    /// restated, so a method added there is covered here without anyone being
    /// told. Matching on exact registered method names (not on a
    /// "looks dotted" heuristic) is what keeps `.mcp.json`, `plugin.toml` and
    /// `hooks.json` out of the way.
    ///
    /// Every description surface is covered — the catalog plus the
    /// registry-only, injected and bridge tables — because each of them ships
    /// its description to the model on every request. A census that
    /// recognised only the catalog shape would go green for the wrong
    /// reason: the question was never whether the rule was right, it was how
    /// many registration shapes the guard recognises.
    #[test]
    fn no_tool_description_tells_the_model_to_call_an_rpc_method() {
        let census = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/gateway/method_census.rs"),
        )
        .expect("method census must be readable");

        // Entries look like: ("plugins.uninstall", Class::Admin),
        let mut methods: Vec<String> = Vec::new();
        for line in census.lines() {
            let line = line.trim_start();
            if !line.starts_with("(\"") {
                continue;
            }
            let Some(rest) = line.strip_prefix("(\"") else {
                continue;
            };
            let Some(name) = rest.split('"').next() else {
                continue;
            };
            if name.contains('.') {
                methods.push(name.to_string());
            }
        }
        assert!(
            methods.len() > 50,
            "only {} methods parsed out of the census — the scanner is not looking where it thinks it is",
            methods.len()
        );

        // The catalog is one of four description surfaces; the other three
        // ship their descriptions on every request as well.
        let shipped: Vec<(&str, &str)> = BUILTIN_TOOL_DEFINITIONS
            .iter()
            .map(|def| (def.name, def.description))
            .chain(
                REGISTRY_ONLY_DESCRIPTIONS
                    .iter()
                    .map(|(name, desc)| (*name, *desc)),
            )
            .chain(
                INJECTED_TOOL_DESCRIPTIONS
                    .iter()
                    .map(|(name, desc, _)| (*name, *desc)),
            )
            .chain(
                BRIDGE_TOOL_DESCRIPTIONS
                    .iter()
                    .map(|(name, desc, _)| (*name, *desc)),
            )
            .collect();
        assert!(
            shipped.len() > BUILTIN_TOOL_DEFINITIONS.len(),
            "the census must cover the registry-only, injected and bridge surfaces too — it \
             collected {} descriptions for a catalog of {}",
            shipped.len(),
            BUILTIN_TOOL_DEFINITIONS.len()
        );

        let mut offenders: Vec<String> = Vec::new();
        for (name, description) in shipped {
            for method in &methods {
                if description.contains(method.as_str()) {
                    offenders.push(format!(
                        "{name}: DESCRIPTION names the RPC method `{method}`, which the model cannot call"
                    ));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "tool descriptions must name tools, not RPC methods:\n  {}",
            offenders.join("\n  ")
        );
    }
}
