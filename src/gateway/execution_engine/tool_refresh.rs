//! Compatibility metadata for the mounted-only MCP face.

/// Convert a plugin tool registration to a unified tool.
pub(crate) fn plugin_tool_to_unified_tool(
    tool: crate::extension::ToolRegistration,
) -> crate::tool_metadata::UnifiedTool {
    let mut unified = crate::tool_metadata::UnifiedTool::new(
        format!("plugin:{}:{}", tool.plugin_id, tool.name),
        &tool.name,
        &tool.description,
        crate::tool_metadata::ToolSource::Plugin {
            plugin_id: tool.plugin_id.clone(),
        },
    );
    unified.parameters_schema = Some(tool.parameters);
    unified
}
