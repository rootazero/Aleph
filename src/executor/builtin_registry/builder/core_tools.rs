use std::collections::HashMap;

use crate::builtin_tools::skill_reader::{
    ListSkillsTool as SkillListTool, ReadSkillTool as SkillReadTool,
};
use crate::builtin_tools::{
    AutomationTool, BashExecTool, CodeExecTool, CtxSearchTool, DesktopTool, FileEditTool,
    FileOpsTool, FileReadTool, FileWriteTool, MediaTool, PdfGenerateTool, PermissionTool, PimTool,
    ReadConfigGuideTool, RecallEventsTool, ScratchpadTool, SearchTool, SelfManageTool,
    SessionDecompressTool, SystemTool,
};
use crate::tool_metadata::{ToolSource, UnifiedTool};
use crate::tools::AlephTool;

use super::BuiltinToolRegistry;

/// Serialize a tool's parameter schema, failing closed.
///
/// A schema that cannot be serialized must not become `{}`: `{}` accepts any
/// argument object, so the model is told the tool takes no arguments and
/// every call is malformed — the registration looks fine and the tool is
/// broken. The failure is logged as an error and the tool receives a schema
/// that rejects every argument, so a broken registration is visible in the
/// log and cannot be called successfully.
///
/// The registration is kept rather than skipped because the surrounding code
/// expects every registered tool to carry a schema; dropping the registration
/// would reproduce the very "advertised without a schema" defect this helper
/// exists to prevent.
///
/// One implementation, shared by the core and the optional registration
/// paths, so the two cannot diverge on failure behaviour.
pub(crate) fn tool_schema<T: schemars::JsonSchema>(name: &str) -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(T)).unwrap_or_else(|e| {
        tracing::error!("Failed to serialize schema for {}: {}", name, e);
        serde_json::json!({
            "type": "object",
            "properties": {},
            "required": [],
            "additionalProperties": false
        })
    })
}

/// Keep the typed contract when the tool description already supplies the annotations.
fn compact_tool_schema<T: schemars::JsonSchema>() -> serde_json::Value {
    fn remove_annotations(schema: &mut schemars::Schema) {
        // Schemars' integer formats repeat the unsigned minimum in this contract.
        for key in ["title", "description", "format"] {
            schema.remove(key);
        }
        schemars::transform::transform_subschemas(&mut remove_annotations, schema);
    }

    let mut settings =
        schemars::generate::SchemaSettings::default().with_transform(remove_annotations);
    settings.meta_schema = None;
    settings
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value()
}

// Keep Surface's shared definitions verbatim and inline only standalone, single-use refs.
fn workspace_document_schema() -> serde_json::Value {
    use aleph_protocol::workbench::{answer::AnswerBlock, catalog::Surface};
    use schemars::transform::{RecursiveTransform, Transform};
    use schemars::{JsonSchema, Schema};
    use serde_json::Value;

    fn compact(schema: &mut Schema, keep_description: bool) {
        RecursiveTransform(|node: &mut Schema| {
            if !keep_description {
                node.remove("description");
            }
            if node.get("type").and_then(Value::as_str) == Some("integer") {
                node.remove("format");
            }
            if node.get("const").is_some_and(Value::is_string)
                && node.get("type").and_then(Value::as_str) == Some("string")
            {
                node.remove("type");
            }
        })
        .transform(schema);
    }

    let mut root = schemars::schema_for!(crate::builtin_tools::workbench::WorkbenchArgs);
    root.remove("$schema");
    root.remove("title");
    let mut single_use = HashMap::new();
    RecursiveTransform(|node: &mut Schema| {
        if let Some(path) = node.get("$ref").and_then(Value::as_str) {
            // Siblings must remain attached to the reference.
            single_use
                .entry(path.to_owned())
                .and_modify(|only| *only = false)
                .or_insert_with(|| node.as_object().is_some_and(|obj| obj.len() == 1));
        }
    })
    .transform(&mut root);

    let catalog = schemars::schema_for!(Surface).to_value();
    let mut inline = HashMap::new();
    let Some(Value::Object(mut defs)) = root.remove("$defs") else {
        return root.to_value();
    };
    compact(&mut root, false);
    defs.retain(|name, definition| {
        if catalog["$defs"].get(name).is_some() {
            return true;
        }
        let Ok(schema): Result<&mut Schema, _> = definition.try_into() else {
            return true;
        };
        // Keep the inline answer's decimal input defaults in the model contract.
        compact(schema, name == AnswerBlock::schema_name().as_ref());
        let path = format!("#/$defs/{name}");
        if single_use.get(&path) == Some(&true) && schema.get("$ref").is_none() {
            inline.insert(path, schema.clone());
            return false;
        }
        true
    });
    root.insert("$defs".into(), Value::Object(defs));
    RecursiveTransform(|node: &mut Schema| {
        if let Some(target) = node
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|path| inline.remove(path))
        {
            *node = target;
        }
    })
    .transform(&mut root);
    root.to_value()
}

// Keep the wire command as the source of truth. Actions with identical payloads
// can share one branch because the required discriminator keeps them disjoint.
fn worktree_manage_schema() -> serde_json::Value {
    use serde_json::{json, Value};
    let mut schema = compact_tool_schema::<crate::capability::worktrees::WorktreeCommand>();
    let Some(branches) = schema["oneOf"].as_array() else {
        return schema;
    };
    let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
    for mut branch in branches.iter().cloned() {
        let Some(action) = branch["properties"]["action"]["const"].as_str() else {
            return schema;
        };
        let action = json!(action);
        let tag = &branch["properties"]["action"];
        if *tag != json!({"type":"string", "const": action}) && *tag != json!({"const": action}) {
            return schema;
        }
        if branch["type"] != "object" {
            return schema;
        }
        branch.as_object_mut().expect("typed branch").remove("type");
        branch["properties"]["action"] = Value::Null;
        if let Some((_, actions)) = groups.iter_mut().find(|(payload, _)| *payload == branch) {
            actions.push(action);
        } else {
            groups.push((branch, vec![action]));
        }
    }
    let compact = groups
        .into_iter()
        .map(|(mut branch, actions)| {
            branch["properties"]["action"] = json!({"enum": actions});
            branch
        })
        .collect();
    schema["oneOf"] = Value::Array(compact);
    schema["type"] = json!("object");
    schema
}

impl BuiltinToolRegistry {
    /// Register always-available core tool metadata with JSON Schema parameters.
    pub(crate) fn register_core_tools(tools: &mut HashMap<String, UnifiedTool>) {
        // Use the same schema registration for production and the budget census.
        crate::builtin_tools::call_lifecycle::CallLifecycleTools::register(tools);

        // Helper: register tool with schema from schemars. `max_result_tokens`
        // is the tool type's `AlephTool::MAX_RESULT_TOKENS`, passed at every
        // site next to its DESCRIPTION: a required argument, so a registration
        // cannot leave it out, and the census
        // `result_budgets_come_from_declarations_and_match_the_retired_name_table`
        // checks each entry against what the tool itself declares.
        fn reg(
            tools: &mut HashMap<String, UnifiedTool>,
            name: &str,
            desc: &str,
            max_result_tokens: Option<usize>,
            schema: serde_json::Value,
        ) {
            let mut ut =
                UnifiedTool::new(format!("builtin:{name}"), name, desc, ToolSource::Builtin);
            ut.parameters_schema = Some(schema);
            ut.max_result_tokens = max_result_tokens;
            tools.insert(name.to_string(), ut);
        }

        if crate::tasks::pr_delegation::bootstrap::registering_tools() {
            use crate::builtin_tools::pr_delegation::PrDelegationTool;
            reg(
                tools,
                "pr_delegation",
                PrDelegationTool::DESCRIPTION,
                PrDelegationTool::MAX_RESULT_TOKENS,
                tool_schema::<crate::tasks::pr_delegation::control::ToolOperation>(
                    PrDelegationTool::NAME,
                ),
            );
        }
        reg(
            tools,
            "worktree_manage",
            crate::capability::worktrees::DESCRIPTION,
            None,
            worktree_manage_schema(),
        );
        reg(
            tools,
            "project_manage",
            <crate::builtin_tools::project_manage::ProjectManageTool as AlephTool>::DESCRIPTION,
            <crate::builtin_tools::project_manage::ProjectManageTool as AlephTool>::MAX_RESULT_TOKENS,
            compact_tool_schema::<crate::builtin_tools::project_manage::ProjectManageArgs>(),
        );
        reg(
            tools,
            "workspace_document",
            crate::builtin_tools::workbench::WorkbenchTool::DESCRIPTION,
            crate::builtin_tools::workbench::WorkbenchTool::MAX_RESULT_TOKENS,
            workspace_document_schema(),
        );
        reg(
            tools,
            "research_contribute",
            crate::builtin_tools::research::ResearchTool::DESCRIPTION,
            crate::builtin_tools::research::ResearchTool::MAX_RESULT_TOKENS,
            tool_schema::<crate::research::Contribution>("research_contribute"),
        );
        reg(
            tools,
            "search",
            SearchTool::DESCRIPTION,
            <SearchTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::search::SearchArgs>("search"),
        );
        reg(
            tools,
            "web_fetch",
            <crate::builtin_tools::WebFetchTool as AlephTool>::DESCRIPTION,
            <crate::builtin_tools::WebFetchTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::web_fetch::WebFetchArgs>("web_fetch"),
        );
        reg(
            tools,
            "file_ops",
            FileOpsTool::DESCRIPTION,
            <FileOpsTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::file_ops::FileOpsArgs>("file_ops"),
        );
        reg(
            tools,
            "file_read",
            FileReadTool::DESCRIPTION,
            <FileReadTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::file_ops::read::FileReadArgs>("file_read"),
        );
        reg(
            tools,
            "grep",
            <crate::builtin_tools::GrepTool as crate::tools::AlephTool>::DESCRIPTION,
            <crate::builtin_tools::GrepTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::GrepArgs>("grep"),
        );
        reg(
            tools,
            "find",
            <crate::builtin_tools::FindTool as crate::tools::AlephTool>::DESCRIPTION,
            <crate::builtin_tools::FindTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::FindArgs>("find"),
        );
        reg(
            tools,
            "file_write",
            FileWriteTool::DESCRIPTION,
            <FileWriteTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::file_ops::write::FileWriteArgs>("file_write"),
        );
        reg(
            tools,
            "file_edit",
            FileEditTool::DESCRIPTION,
            <FileEditTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::file_ops::edit::FileEditArgs>("file_edit"),
        );
        reg(
            tools,
            "bash",
            <BashExecTool as crate::tools::AlephTool>::DESCRIPTION,
            <BashExecTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::bash_exec::BashExecArgs>("bash"),
        );
        reg(
            tools,
            "code_exec",
            CodeExecTool::DESCRIPTION,
            <CodeExecTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::code_exec::CodeExecArgs>("code_exec"),
        );
        reg(
            tools,
            crate::capability::codemode::NAME,
            crate::capability::codemode::CodeModeTool::DESCRIPTION,
            crate::capability::codemode::CodeModeTool::MAX_RESULT_TOKENS,
            tool_schema::<crate::capability::codemode::CodeModeRequest>(
                crate::capability::codemode::NAME,
            ),
        );
        use crate::capability::code_workers as workers;
        reg(
            tools,
            workers::START,
            workers::CodeWorkerStart::DESCRIPTION,
            workers::CodeWorkerStart::MAX_RESULT_TOKENS,
            tool_schema::<workers::WorkerBatchRequest>(workers::START),
        );
        reg(
            tools,
            workers::STATUS,
            workers::CodeWorkerStatus::DESCRIPTION,
            workers::CodeWorkerStatus::MAX_RESULT_TOKENS,
            tool_schema::<workers::WorkerStatusRequest>(workers::STATUS),
        );
        reg(
            tools,
            workers::APPLY,
            workers::CodeWorkerApply::DESCRIPTION,
            workers::CodeWorkerApply::MAX_RESULT_TOKENS,
            tool_schema::<workers::ApplyCandidateRequest>(workers::APPLY),
        );
        if let Some(tool) = tools.get_mut(workers::APPLY) {
            *tool = tool.clone().with_requires_confirmation(true);
        }
        reg(
            tools,
            "code_check",
            crate::builtin_tools::code_check::CodeCheckTool::DESCRIPTION,
            <crate::builtin_tools::code_check::CodeCheckTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::code_check::CodeCheckArgs>("code_check"),
        );
        reg(
            tools,
            "pdf_generate",
            PdfGenerateTool::DESCRIPTION,
            <PdfGenerateTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::pdf_generate::PdfGenerateArgs>("pdf_generate"),
        );
        reg(
            tools,
            "skill_list",
            SkillListTool::DESCRIPTION,
            <SkillListTool as AlephTool>::MAX_RESULT_TOKENS,
            // The handler reads a `filter` keyword, so the schema has to
            // declare it: a schema that names no argument cannot express the
            // filter the tool has always honoured.
            tool_schema::<crate::builtin_tools::skill_reader::ListSkillsArgs>("skill_list"),
        );
        reg(
            tools,
            "skill_read",
            SkillReadTool::DESCRIPTION,
            <SkillReadTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::skill_reader::ReadSkillArgs>("skill_read"),
        );
        reg(
            tools,
            "read_config_guide",
            ReadConfigGuideTool::DESCRIPTION,
            <ReadConfigGuideTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::config_guide::ReadConfigGuideArgs>(
                "read_config_guide",
            ),
        );
        reg(
            tools,
            "context_status",
            <crate::builtin_tools::ContextStatusTool as AlephTool>::DESCRIPTION,
            <crate::builtin_tools::ContextStatusTool as AlephTool>::MAX_RESULT_TOKENS,
            compact_tool_schema::<crate::builtin_tools::ContextStatusArgs>(),
        );
        reg(
            tools,
            "ctx_search",
            CtxSearchTool::DESCRIPTION,
            <CtxSearchTool as AlephTool>::MAX_RESULT_TOKENS,
            compact_tool_schema::<crate::builtin_tools::ctx_search::CtxSearchArgs>(),
        );
        reg(
            tools,
            "recall_events",
            RecallEventsTool::DESCRIPTION,
            <RecallEventsTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::recall_events::RecallEventsArgs>("recall_events"),
        );
        reg(
            tools,
            "session_decompress",
            SessionDecompressTool::DESCRIPTION,
            <SessionDecompressTool as AlephTool>::MAX_RESULT_TOKENS,
            compact_tool_schema::<crate::builtin_tools::SessionDecompressArgs>(),
        );
        reg(
            tools,
            "self_manage",
            SelfManageTool::DESCRIPTION,
            <SelfManageTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::self_manage::SelfManageArgs>("self_manage"),
        );
        // Always-on: the hook registry it reads is the process-global
        // extension manager, so there is no service dependency to wait for.
        // It must stay reachable even when no hooks are registered — "nothing
        // is wired up" is itself the answer someone debugging a dead hook
        // needs, and an absent tool cannot give it.
        reg(
            tools,
            "hooks_manage",
            crate::builtin_tools::HooksManageTool::DESCRIPTION,
            <crate::builtin_tools::HooksManageTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::hooks_manage::HooksManageArgs>("hooks_manage"),
        );
        // Same argument as hooks_manage: the answer to "why isn't my plugin
        // working?" is a listing, and an absent tool cannot give it. Plugins
        // were the only extension kind with no tool face (R8).
        reg(
            tools,
            "plugin_manage",
            crate::builtin_tools::PluginManageTool::DESCRIPTION,
            <crate::builtin_tools::PluginManageTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::plugin_manage::PluginManageArgs>("plugin_manage"),
        );
        reg(tools, "context_plugin",
            crate::builtin_tools::context_plugin::ContextPluginTool::DESCRIPTION,
            <crate::builtin_tools::context_plugin::ContextPluginTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::context_plugin::ContextPluginArgs>("context_plugin"));
        // Always-on: the ledger it reads is a process global installed at boot,
        // so this tool has no service dependency to wait for. It must be
        // reachable even when the ledger is NOT installed — it then says so
        // explicitly, which is the whole point (an audit reader that silently
        // returns nothing is how the last audit surface came to lie).
        reg(
            tools,
            "agent_identity",
            crate::builtin_tools::agent_identity::AgentIdentityTool::DESCRIPTION,
            <crate::builtin_tools::agent_identity::AgentIdentityTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::agent_identity::AgentIdentityArgs>("agent_identity"),
        );
        reg(
            tools,
            "self_config",
            crate::builtin_tools::self_config::SelfConfigTool::DESCRIPTION,
            <crate::builtin_tools::self_config::SelfConfigTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::self_config::SelfConfigArgs>("self_config"),
        );
        reg(
            tools,
            "list_models",
            crate::builtin_tools::list_models::ListModelsTool::DESCRIPTION,
            <crate::builtin_tools::list_models::ListModelsTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::list_models::ListModelsArgs>("list_models"),
        );
        reg(
            tools,
            "runtime_manage",
            crate::builtin_tools::runtime_manage::RuntimeManageTool::DESCRIPTION,
            <crate::builtin_tools::runtime_manage::RuntimeManageTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::runtime_manage::RuntimeManageArgs>("runtime_manage"),
        );
        reg(
            tools,
            "desktop",
            DesktopTool::DESCRIPTION,
            <DesktopTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::desktop::DesktopArgs>("desktop"),
        );
        reg(
            tools,
            "pim",
            PimTool::DESCRIPTION,
            <PimTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::pim::PimArgs>("pim"),
        );
        reg(
            tools,
            "system",
            SystemTool::DESCRIPTION,
            <SystemTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::system_tool::SystemArgs>("system"),
        );
        reg(
            tools,
            "automation",
            AutomationTool::DESCRIPTION,
            <AutomationTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::automation_tool::AutomationArgs>("automation"),
        );
        use crate::builtin_tools::shell_access::{ShellAccessArgs, ShellAccessTool};
        reg(
            tools,
            ShellAccessTool::NAME,
            ShellAccessTool::DESCRIPTION,
            ShellAccessTool::MAX_RESULT_TOKENS,
            tool_schema::<ShellAccessArgs>(ShellAccessTool::NAME),
        );
        reg(
            tools,
            "permission",
            PermissionTool::DESCRIPTION,
            <PermissionTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::permission_tool::PermissionArgs>("permission"),
        );
        reg(
            tools,
            "media",
            MediaTool::DESCRIPTION,
            <MediaTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::media_tool::MediaArgs>("media"),
        );
        reg(
            tools,
            "scratchpad",
            ScratchpadTool::DESCRIPTION,
            <ScratchpadTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::scratchpad::ScratchpadArgs>("scratchpad"),
        );
        reg(
            tools,
            "goal",
            crate::builtin_tools::GoalTool::DESCRIPTION,
            <crate::builtin_tools::GoalTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::goal::GoalArgs>("goal"),
        );
        reg(
            tools,
            "loop",
            crate::builtin_tools::LoopTool::DESCRIPTION,
            <crate::builtin_tools::LoopTool as AlephTool>::MAX_RESULT_TOKENS,
            compact_tool_schema::<crate::builtin_tools::loop_manage::LoopArgs>(),
        );
        reg(
            tools,
            "loop_graph",
            crate::builtin_tools::LoopGraphTool::DESCRIPTION,
            <crate::builtin_tools::LoopGraphTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::loop_graph_manage::LoopGraphArgs>("loop_graph"),
        );
        reg(
            tools,
            "strategy",
            crate::builtin_tools::StrategyTool::DESCRIPTION,
            <crate::builtin_tools::StrategyTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::strategy_manage::StrategyArgs>("strategy"),
        );
        reg(
            tools,
            "media_send",
            crate::builtin_tools::media_send::MediaSendTool::DESCRIPTION,
            <crate::builtin_tools::media_send::MediaSendTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::media_send::MediaSendArgs>("media_send"),
        );
        reg(
            tools,
            "artifact_publish",
            crate::builtin_tools::artifact_publish::ArtifactPublishTool::DESCRIPTION,
            <crate::builtin_tools::artifact_publish::ArtifactPublishTool as AlephTool>::MAX_RESULT_TOKENS,
            tool_schema::<crate::builtin_tools::artifact_publish::ArtifactPublishArgs>(
                "artifact_publish",
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::BuiltinToolRegistry;

    #[test]
    fn gemini_exposes_every_worktree_action_and_field() {
        let original =
            super::compact_tool_schema::<crate::capability::worktrees::WorktreeCommand>();
        let mut schema = super::worktree_manage_schema();
        crate::providers::gemini::schema::clean_schema_for_gemini(&mut schema);
        let props = &schema["properties"];
        assert_eq!(props["action"]["type"], "string");
        let actions = props["action"]["enum"].as_array().unwrap();
        let branches = original["oneOf"].as_array().unwrap();
        assert_eq!(actions.len(), branches.len());
        assert_eq!(schema["required"], serde_json::json!(["action"]));
        let cursor = props["cursor"]["anyOf"].as_array().unwrap();
        for ty in ["string", "integer"] {
            assert!(cursor.iter().any(|alt| alt["type"] == ty));
        }
        let port = &props["command"]["properties"]["port"];
        for field in ["fixed", "env", "argument"] {
            assert!(port["properties"].get(field).is_some());
        }
        assert!(port.get("required").is_none());
        let preset = &props["preview_presets"]["items"]["properties"]["port"];
        assert_eq!(preset["required"], serde_json::json!(["kind"]));
        assert_eq!(
            preset["properties"]["kind"]["enum"],
            serde_json::json!(["fixed", "environment", "argument"])
        );
        for branch in branches {
            assert!(actions.contains(&branch["properties"]["action"]["const"]));
            for field in branch["properties"].as_object().unwrap().keys() {
                assert!(props.get(field).is_some(), "missing {field}");
            }
        }
    }

    #[test]
    fn worktree_manage_preserves_every_action_payload() {
        use serde_json::json;
        let original =
            super::compact_tool_schema::<crate::capability::worktrees::WorktreeCommand>();
        let compact = super::worktree_manage_schema();
        assert_eq!(compact["type"], "object");
        let mut expected = original["oneOf"].as_array().unwrap().clone();
        for branch in compact["oneOf"].as_array().unwrap() {
            for action in branch["properties"]["action"]["enum"].as_array().unwrap() {
                let index = expected
                    .iter()
                    .position(|item| item["properties"]["action"]["const"] == *action)
                    .unwrap();
                let payload = expected.remove(index);
                let mut expanded = branch.clone();
                expanded["type"] = json!("object");
                expanded["properties"]["action"] = payload["properties"]["action"].clone();
                assert_eq!(expanded, payload);
            }
        }
        assert!(expected.is_empty());
        assert_eq!(compact["$defs"], original["$defs"]);
    }

    #[test]
    fn workspace_document_schema_preserves_model_calls() {
        use crate::builtin_tools::workbench::WorkbenchArgs;
        use serde_json::{json, Value};

        let mut tools = HashMap::new();
        BuiltinToolRegistry::register_core_tools(&mut tools);
        let schema = tools["workspace_document"]
            .parameters_schema
            .as_ref()
            .unwrap();
        let original = schemars::schema_for!(WorkbenchArgs).to_value();
        let validator = jsonschema::validator_for(schema).unwrap();
        let mut create = json!({"action":"create", "request_id":"r", "document":{
            "key":{"session":"s","kind":"surface","id":"a"},"revision":"0",
            "body":{"kind":"surface","catalog_version":1,"surface_kind":"form",
                "layout":[],"components":[],"inputs":{},"references":[],"complete":false}}});
        for version in [1, 2, 3] {
            create["document"]["body"]["catalog_version"] = json!(version);
            assert_eq!(validator.is_valid(&create), version <= 2);
            if version <= 2 {
                serde_json::from_value::<WorkbenchArgs>(create.clone()).unwrap();
            }
        }
        let mut answer = json!({"action":"present_answer","block":{
            "catalog_version":2,"id":"a","fallback":"answer","complete":true,
            "layout":[{"id":"t"}],"components":[{"type":"text","id":"t","text":"hello"}],
            "inputs":{},"series":[]}});
        assert!(validator.is_valid(&answer));
        serde_json::from_value::<WorkbenchArgs>(answer.clone()).unwrap();
        answer["block"]["components"][0]["type"] = json!("unknown");
        assert!(!validator.is_valid(&answer));
        assert!(serde_json::from_value::<WorkbenchArgs>(answer).is_err());

        // Expand only the removed definitions. Shared and recursive refs (Op) must stay intact.
        use crate::providers::protocols::openai_common::openai_strict_schema::deref_json_schema;
        let encoded = schema.to_string();
        let guidance = &original["$defs"]["AnswerBlock"]["properties"]["inputs"]["description"];
        assert!(encoded.contains(&guidance.to_string()));
        let mut expected = original;
        let mut removed = serde_json::Map::new();
        expected["$defs"]
            .as_object_mut()
            .unwrap()
            .retain(|key, value| {
                if schema["$defs"].get(key).is_some() {
                    return true;
                }
                removed.insert(key.clone(), value.take());
                false
            });
        let mut expanded = json!({"$defs":removed,"contract":expected});
        deref_json_schema(&mut expanded);
        fn constraints(value: Value) -> Value {
            use schemars::transform::{RecursiveTransform, Transform};
            use schemars::Schema;
            let mut root = Schema::try_from(value).unwrap();
            root.remove("$schema");
            root.remove("title");
            RecursiveTransform(|node: &mut Schema| {
                node.remove("description");
                if node.get("type") == Some(&json!("integer")) {
                    node.remove("format");
                }
                if node.get("const").is_some_and(Value::is_string) && node.get("type").is_none() {
                    node.insert("type".into(), json!("string"));
                }
            })
            .transform(&mut root);
            root.to_value()
        }
        assert_eq!(
            constraints(schema.clone()),
            constraints(expanded["contract"].take())
        );
        let catalog = schemars::schema_for!(aleph_protocol::workbench::catalog::Surface).to_value();
        for (name, definition) in catalog["$defs"].as_object().unwrap() {
            assert_eq!(&schema["$defs"][name], definition, "{name}");
        }
        // Existing tool size plus remaining registry headroom (121,632 of 123,238 bytes).
        assert!(
            encoded.len() <= 12_047 + (123_238 - 121_632),
            "{} bytes",
            encoded.len()
        );
    }

    #[test]
    fn workspace_document_catalog_matches_surface_schema() {
        use aleph_protocol::workbench::catalog::Surface;
        let mut tools = HashMap::new();
        BuiltinToolRegistry::register_core_tools(&mut tools);
        let schema = tools["workspace_document"]
            .parameters_schema
            .as_ref()
            .unwrap();
        let catalog = serde_json::to_value(schemars::schema_for!(Surface)).unwrap();
        for name in [
            "Component",
            "EmbedRole",
            "Action",
            "Placement",
            "Reference",
            "SourceKind",
        ] {
            assert!(catalog["$defs"][name].is_object(), "{name}");
            assert_eq!(schema["$defs"][name], catalog["$defs"][name]);
        }
        assert_eq!(
            schema["$defs"]["Component"]["oneOf"]
                .as_array()
                .unwrap()
                .len(),
            7
        );
        assert!(schema.to_string().contains("include_catalog"));
        let description = <crate::builtin_tools::workbench::WorkbenchTool as crate::tools::AlephTool>::DESCRIPTION;
        let head = description.split(". ").next().unwrap();
        assert!(
            head.contains("include_catalog=true") && head.contains("v2 only if listed this turn")
        );
        assert!(description.contains("omit parent for roots"));
        assert_eq!(
            schema["$defs"]["Action"]["oneOf"].as_array().unwrap().len(),
            2
        );
    }

    #[test]
    fn project_manage_exposes_the_directory_action_to_the_runtime() {
        let mut tools = HashMap::new();
        BuiltinToolRegistry::register_core_tools(&mut tools);
        let schema = tools
            .get("project_manage")
            .and_then(|tool| tool.parameters_schema.as_ref())
            .expect("the canonical registry needs a project_manage router");
        assert!(schema["properties"]["path"].is_object());
        assert!(schema.to_string().contains("\"switch_directory\""));
    }

    /// The `skill_list` handler reads a `filter` keyword. Its schema used to
    /// declare no arguments at all, so the model could not express the
    /// filter through the schema the tool advertises.
    #[test]
    fn skill_list_schema_declares_the_filter_it_reads() {
        let mut tools = HashMap::new();
        BuiltinToolRegistry::register_core_tools(&mut tools);

        let schema = tools
            .get("skill_list")
            .and_then(|tool| tool.parameters_schema.as_ref())
            .expect("skill_list must be registered with a schema");
        let filter = &schema["properties"]["filter"];
        assert!(
            !filter.is_null(),
            "skill_list's schema must declare the `filter` argument"
        );
        let types: Vec<&str> = filter["type"]
            .as_array()
            .expect("filter must declare a type")
            .iter()
            .filter_map(|t| t.as_str())
            .collect();
        assert!(
            types.contains(&"string"),
            "filter must be a string keyword, got {types:?}"
        );
    }
}
