//! Unified Slash Command Parser
//!
//! Delegates all command resolution to `ToolCatalog`.

use crate::sync_primitives::Arc;
use crate::tool_metadata::{ToolCatalog, ToolSource, ToolSourceType, UnifiedTool};

/// Parsed command result
#[derive(Debug, Clone)]
pub struct ParsedCommand {
    /// Command source type — the source's provenance label (`Builtin` /
    /// `Native` / `Plugin` / `Custom` / `Mcp` / `Skill`).
    ///
    /// The execution engine dispatches on [`CommandContext`]; this records
    /// which arm of the catalog the row came from.
    pub source_type: ToolSourceType,
    /// Canonical [`UnifiedTool::name`] of the resolved tool — **not** the
    /// literal word the user typed. Aliases (`/new` → `session_new`) and the
    /// Telegram `@botname` suffix are resolved away by `ToolCatalog` before
    /// this struct is built, so the value here is always the registry's
    /// canonical name. Use a substring of the original input if you need to
    /// echo back what the user typed.
    pub command_name: String,
    /// Canonical registry id of the resolved tool, verbatim from
    /// [`UnifiedTool::id`] (e.g. `builtin:session_new`, `mcp:fs:read_file`,
    /// `plugin:diag:ping`, `custom:3:translate`).
    ///
    /// `resolve_command` already knows the full id; carrying it here means
    /// the fast-path serializer (`serialize_parsed_command`, shared by
    /// `chat.send` and the channel router) no longer reconstructs it lossily
    /// from `source_type` + `command_name` — a reconstruction that silently
    /// dropped the MCP server, plugin id, and custom rule-index segments.
    pub tool_id: String,
    /// Arguments after the command name
    pub arguments: Option<String>,
    /// Command-specific context
    pub context: CommandContext,
    /// The plugin that owns the resolved entry, as
    /// `extension::visibility::catalog_owner` derives it (`ToolSource::Plugin`,
    /// a plugin-registered `ToolSource::Skill`, or a plugin-declared MCP
    /// server), for the visibility gate at the mode consumer. `None` = not
    /// plugin-owned.
    pub owning_plugin: Option<String>,
}

/// Command-specific context based on source type.
///
/// `Builtin` is the **dispatch shape**, not the source: `Builtin` /
/// `Native` / `Plugin` all land here. For `Builtin` and `Native` the
/// `tool_name` field holds `UnifiedTool::name` (bare, e.g. `session_new`);
/// for `Plugin` it holds the full `UnifiedTool::id` (namespaced, e.g.
/// `plugin:diagnostics:ping`) — both are valid keys for the direct-tool
/// fast path. Read `source_type` on the enclosing `ParsedCommand` for the
/// actual source.
#[derive(Debug, Clone)]
pub enum CommandContext {
    /// A recognized slash command whose administrative activation is off.
    Disabled,
    /// Builtin / native / plugin command — direct-tool fast path.
    Builtin {
        /// Direct-tool dispatch target. See the variant doc for what each
        /// producer writes here.
        tool_name: String,
    },
    /// List tools currently visible for one MCP server.
    McpServer { server_name: String },
    /// MCP tool context
    Mcp {
        /// Server name
        server_name: String,
    },
    /// Skill context
    Skill {
        /// Skill ID
        skill_id: String,
        /// Skill name for display
        display_name: String,
        /// The row's declared `allowed-tools:`, validated at registration. A
        /// plugin command's is its tool RESTRICTION: `None` = declared nothing
        /// (allow-all); `Some(vec![])` = explicit deny-all. Do not flatten: an
        /// empty allow-set means allow-all downstream. A skill's pre-grants
        /// rather than restricts.
        ///
        /// Which of the two a row carries is decided at RUN time, not here:
        /// `execution_engine::slash_skill_pregrant::registered_skill` resolves
        /// the mode's `skill_id` against the `SkillSystem` manifest store and
        /// checks the owner — `Some` ⇒ pre-grant, `None` ⇒ restriction. The
        /// list itself travels in the mode JSON's `allowed_tools` key, which
        /// is where the pre-grant path reads it back out of; it does NOT come
        /// from the skill file.
        ///
        /// The two readings are kept apart by the id namespaces, which are
        /// disjoint by construction: a plugin COMMAND's id is plugin-qualified
        /// — `extension::registry::types::namespaced_component_key` drops the
        /// `<plugin_id>:` prefix only for an empty plugin id, and the plugin
        /// registry refuses such a registration outright
        /// (`extension::registry::plugin_registry`) — while a skill
        /// manifest's id comes from its `name:` through a strict charset
        /// transform that maps every character outside `[a-z0-9._]` to `-`
        /// (`skill::manifest`), so it can never contain the `:` that
        /// qualifies a command. A command's id therefore never resolves to a
        /// manifest, and its list is always read as a restriction. Were that
        /// ever to change, a command's restriction would be stamped as a
        /// pre-grant — the approval bypass
        /// `execution_engine::slash_skill_scope` warns about.
        allowed_tools: Option<Vec<String>>,
    },
    /// A Skill capability selected by a human slash request.
    ProviderSkill {
        skill_id: String,
        display_name: String,
        root_id: String,
        digest: String,
        generation: u64,
    },
    /// Custom command context — an operator-declared `[[rules]]` command.
    ///
    /// A marker, not a payload: the rule's `system_prompt` and `regex`
    /// reach the model as the tool's **description** (truncated to 100
    /// chars) and stay on the tool itself as `routing_system_prompt` /
    /// `routing_regex`. Copying them into the mode JSON gave the slash
    /// envelope two keys that nothing ever read — the envelope's `"custom"`
    /// arm falls through to the agent loop without looking at them — so the
    /// copies are gone and the tool keeps the originals.
    Custom,
}

/// Unified command parser — delegates to `ToolCatalog`
pub struct CommandParser {
    /// Tool registry for command resolution
    tool_registry: Arc<ToolCatalog>,
}

pub(crate) async fn provider_skill_is_invocable(
    entry: &crate::skill::provider::SkillEntry,
) -> bool {
    skill_has_slash_alias(&entry.summary.metadata)
        && crate::skill::provider::is_enabled(&entry.summary.metadata).await
}

fn skill_has_slash_alias(metadata: &crate::domain::skill::SkillMetadata) -> bool {
    metadata.is_user_invocable()
        && !metadata.id.as_str().is_empty()
        && metadata
            .id
            .as_str()
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

impl CommandParser {
    /// Create a new command parser backed by `ToolCatalog`
    #[must_use]
    pub const fn new(tool_registry: Arc<ToolCatalog>) -> Self {
        Self { tool_registry }
    }

    /// Parse user input as a slash command (async)
    ///
    /// Returns `Some(ParsedCommand)` if the input matches a registered command.
    /// Only processes inputs starting with '/'.
    pub async fn parse_async(&self, input: &str) -> Option<ParsedCommand> {
        let trimmed = input.trim();
        if !trimmed.starts_with('/') {
            return None;
        }

        self.parse_resolved(trimmed).await
    }

    /// Resolve a project command's logical namespace in the caller's workspace.
    pub(crate) async fn parse_in_workspace(
        &self,
        input: &str,
        workspace: Option<&std::path::Path>,
    ) -> Option<ParsedCommand> {
        use crate::extension::visibility::{PluginInstanceKey, ScopeKey, VisibilityCtx};

        let input = input.trim();
        let visibility = VisibilityCtx {
            project_root: workspace.map(crate::extension::visibility::canonical_root),
        };
        let visible = crate::extension::visibility::manager_backed_owner_visible();
        let command = input.strip_prefix('/')?;
        let first = command.split_whitespace().next()?;
        if let Some(id) = first.strip_prefix("mcp:").filter(|id| !id.is_empty()) {
            if !id.contains(':') {
                let access =
                    crate::extension::plugin_target::PluginAccess::Scoped(visibility.clone());
                if self
                    .tool_registry
                    .command_mcp()
                    .is_some_and(|manager| manager.server_in_scope(id, &access))
                {
                    let context = if self.tool_registry.mcp_command_enabled(id).await {
                        CommandContext::McpServer {
                            server_name: id.to_owned(),
                        }
                    } else {
                        CommandContext::Disabled
                    };
                    return Some(ParsedCommand {
                        source_type: ToolSourceType::Mcp,
                        command_name: first.to_owned(),
                        tool_id: first.to_owned(),
                        arguments: None,
                        context,
                        owning_plugin: None,
                    });
                }
            }
        }
        if let Some((root, (plugin_id, name))) =
            visibility.project_root.as_ref().zip(first.split_once(':'))
        {
            let key = PluginInstanceKey::new(ScopeKey::Project(root.clone()), plugin_id.into());
            let owner = key.runtime_key();
            if visible(&owner, &visibility) {
                let scoped = format!("/{owner}:{name}{}", &command[first.len()..]);
                if let Some(parsed) = self.parse_resolved(&scoped).await {
                    if parsed.owning_plugin.as_deref() == Some(owner.as_str()) {
                        return Some(parsed);
                    }
                }
            }
        }
        let parsed = self.parse_resolved(input).await?;
        if let Some(owner) = parsed.owning_plugin.as_deref() {
            if !visible(owner, &visibility) {
                return None;
            }
        }
        Some(parsed)
    }

    /// Discover an otherwise unknown human slash command after the caller's
    /// request and workspace have been admitted.
    pub(crate) async fn resolve_provider_skill(
        &self,
        input: &str,
        workspace: Option<&std::path::Path>,
        agent: &str,
    ) -> Option<ParsedCommand> {
        use crate::skill::provider::{SkillAccess, SkillContext};

        let command = input.trim().strip_prefix('/')?;
        let first = command.split_whitespace().next()?;
        let id = first.split('@').next()?;
        if id.is_empty()
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        {
            return None;
        }
        let provider = crate::skill::provider::current()?;
        let context = SkillContext::authorized(workspace, Some(agent), None);
        let catalog = provider
            .catalog(&context, SkillAccess::Explicit)
            .await
            .ok()?;
        let entry = catalog
            .entries
            .iter()
            .find(|entry| entry.summary.metadata.id.as_str() == id)?;
        let metadata = &entry.summary.metadata;
        if !skill_has_slash_alias(metadata) {
            return None;
        }
        let enabled = crate::skill::provider::is_enabled(metadata).await;
        let ticket = &entry.summary.ticket;
        let arguments = command[first.len()..].trim();
        Some(ParsedCommand {
            source_type: ToolSourceType::Skill,
            command_name: id.to_owned(),
            tool_id: format!(
                "{}:{}",
                entry.lease.descriptor.id.namespace, entry.lease.descriptor.id.name
            ),
            arguments: (!arguments.is_empty()).then(|| arguments.to_owned()),
            owning_plugin: None,
            context: if enabled {
                CommandContext::ProviderSkill {
                    skill_id: id.to_owned(),
                    display_name: metadata.name.clone(),
                    root_id: ticket.root_id.clone(),
                    digest: hex::encode(ticket.digest),
                    generation: entry.provider_generation(),
                }
            } else {
                CommandContext::Disabled
            },
        })
    }

    async fn parse_resolved(&self, input: &str) -> Option<ParsedCommand> {
        let resolved = self.tool_registry.resolve_command(input).await?;

        // `ParsedCommand` needs `name`/`id` *and* context derivation consumes
        // the tool, so those two fields are cloned once; every other field
        // moves into the `CommandContext` without cloning.
        let source_type = ToolSourceType::from(&resolved.tool.source);
        // The list faces filter on the same derivation, so what `/help`
        // offers and what the fast path admits cannot disagree.
        let owning_plugin =
            crate::extension::visibility::catalog_owner(&resolved.tool).map(str::to_owned);
        let command_name = resolved.tool.name.clone();
        let tool_id = resolved.tool.id.clone();
        let enabled = match &resolved.tool.source {
            ToolSource::Mcp { server } => self.tool_registry.mcp_command_enabled(server).await,
            _ => self.tool_registry.command_is_enabled(&tool_id).await,
        };
        let context = if enabled {
            tool_to_command_context(resolved.tool)?
        } else {
            CommandContext::Disabled
        };

        Some(ParsedCommand {
            source_type,
            command_name,
            tool_id,
            arguments: resolved.arguments,
            context,
            owning_plugin,
        })
    }

    /// Get a reference to the underlying `ToolCatalog`.
    ///
    /// Returns `&ToolCatalog` (auto-deref from the inner `Arc`) — all current
    /// callers treat it as a borrowed catalog.
    ///
    /// This borrowed accessor is the ONLY way to reach the catalog. Every
    /// slash surface resolves against ONE catalog — the `ToolCatalog` is what
    /// is shared, and the parsers wrapping it (the one behind
    /// `crate::command::CommandParserCell`, and the one the gateway's
    /// `InboundRouter` builds) are two views of that one catalog. Handing out
    /// a clone of the `Arc` would create a second owner, and two owners of
    /// the catalog are how the slash surfaces drift apart on what `/foo`
    /// means.
    #[must_use]
    pub fn tool_registry(&self) -> &ToolCatalog {
        &self.tool_registry
    }
}

/// Derive `CommandContext` from `UnifiedTool` fields.
///
/// Takes the tool by value so every context field moves instead of cloning;
/// the caller clones `name`/`id` up front for `ParsedCommand`.
///
/// Returns `None` for a metadata `ToolSource` variant this crate does not
/// know: the enum is `#[non_exhaustive]` since the P0 Task 2 move to
/// `aleph-slot-api`, and silently folding an unknown source into
/// `Builtin` would route it through the wrong execution path. Fail-closed
/// instead (approved caller-gate ruling).
fn tool_to_command_context(tool: UnifiedTool) -> Option<CommandContext> {
    Some(match tool.source {
        ToolSource::Builtin | ToolSource::Native => CommandContext::Builtin {
            tool_name: tool.name,
        },
        ToolSource::Mcp { server } => CommandContext::Mcp {
            server_name: server,
        },
        // No `instructions` field: skill registration deliberately leaves
        // `routing_system_prompt` unset. The skill's description reaches the
        // model through the `<available_skills>` block and its body only
        // through `skill_read`; carrying a third copy here had no reader.
        ToolSource::Skill { id, .. } => CommandContext::Skill {
            skill_id: id,
            display_name: tool.display_name,
            allowed_tools: tool.routing_capabilities,
        },
        // No `system_prompt` / `pattern` copy: the rule's prompt and regex
        // live on the tool itself (`routing_system_prompt` /
        // `routing_regex`) and the prompt reaches the model as the tool's
        // description. Carrying them here produced two mode-JSON keys that
        // no reader ever read.
        //
        // No `provider`: `RoutingRuleConfig::provider` is required by
        // config validation and read by nothing. There is no agent-loop
        // routing pass that resolves it — an earlier version of this
        // comment claimed there was, sourced from a struct doc that
        // contradicted its own module doc. `register_custom_commands`
        // settles it: it copies `regex` and `system_prompt` onto the tool
        // and never touches `provider`.
        ToolSource::Custom { .. } => CommandContext::Custom,
        ToolSource::Plugin { .. } => CommandContext::Builtin {
            // Plugin tools live in the tool registry under their namespaced id
            // (`plugin:<plugin_id>:<name>`) and are invoked through the
            // direct-tool fast path. Routing them as `Mcp` mangled the id into
            // `mcp__plugin:<id>_<name>`, which never matched a registered tool,
            // so every plugin slash command failed with a hard execution error.
            tool_name: tool.id,
        },
        // `ToolSource` is `#[non_exhaustive]` and lives in another crate:
        // refuse to guess a context for a variant added after this match.
        //
        // The refusal is fail-closed and does not fail the parse: `parse_async`
        // turns the `None` into "this input is not a command", so the slash
        // command degrades into a plain chat turn. The `warn!` below is what
        // records that degradation — without it, a new `ToolSource` variant
        // looks exactly like a command that was never registered.
        unknown => {
            tracing::warn!(
                tool_id = %tool.id,
                tool_source = ?unknown,
                "unknown tool source: the slash command has no command context \
                 and degrades to a plain chat turn"
            );
            return None;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RoutingRuleConfig;

    fn create_test_registry() -> Arc<ToolCatalog> {
        Arc::new(ToolCatalog::new())
    }

    #[tokio::test]
    async fn disabled_builtin_remains_recognized_by_canonical_name_and_alias() {
        let catalog = create_test_registry();
        catalog.register_builtin_tools().await;
        let config = Arc::new(tokio::sync::RwLock::new(crate::Config::default()));
        catalog.bind_command_config(&config);
        let parser = CommandParser::new(catalog.clone());
        assert!(parser.parse_async("/cron").await.is_some());
        config
            .write()
            .await
            .commands
            .builtin_enabled
            .insert("builtin:cron_manage".into(), false);

        for input in ["/cron status", "/cron_manage status"] {
            let parsed = parser.parse_async(input).await.unwrap();
            assert!(matches!(parsed.context, CommandContext::Disabled));
            assert_eq!(parsed.tool_id, "builtin:cron_manage");
        }
        assert!(!catalog
            .list_root_commands()
            .await
            .iter()
            .any(|entry| entry.id == "builtin:cron_manage"));
        assert!(!catalog
            .suggest_commands("cron", 10)
            .await
            .iter()
            .any(|name| name.contains("cron")));
    }

    #[tokio::test]
    async fn test_parse_async_found() {
        let registry = create_test_registry();
        let rules = vec![RoutingRuleConfig {
            regex: "^/search".to_string(),
            provider: Some("openai".to_string()),
            system_prompt: Some("Search the web".to_string()),
            ..Default::default()
        }];
        registry.register_custom_commands(&rules).await;

        let parser = CommandParser::new(registry);
        let result = parser.parse_async("/search weather").await;
        assert!(result.is_some());
        let cmd = result.unwrap();
        assert_eq!(cmd.command_name, "search");
        assert_eq!(cmd.arguments, Some("weather".to_string()));
        assert!(matches!(cmd.source_type, ToolSourceType::Custom));
    }

    #[tokio::test]
    async fn test_parse_async_not_found() {
        let registry = create_test_registry();
        let parser = CommandParser::new(registry);
        assert!(parser.parse_async("/unknown").await.is_none());
    }

    #[tokio::test]
    async fn test_parse_async_not_slash() {
        let registry = create_test_registry();
        let parser = CommandParser::new(registry);
        assert!(parser.parse_async("hello").await.is_none());
    }

    /// A plugin slash command must resolve to a direct-tool context carrying the
    /// registry's canonical id (`plugin:<id>:<name>`). Routing it as `Mcp`
    /// previously mangled the id and broke every plugin slash command.
    #[tokio::test]
    async fn test_parse_async_plugin_routes_to_direct_tool() {
        let registry = create_test_registry();
        registry
            .register_plugin_tools(&[(
                "diagnostics".to_string(),
                "ping".to_string(),
                "Ping the host".to_string(),
            )])
            .await;

        let parser = CommandParser::new(registry);
        let cmd = parser
            .parse_async("/ping localhost")
            .await
            .expect("plugin slash command should resolve");

        assert_eq!(cmd.command_name, "ping");
        assert_eq!(cmd.arguments, Some("localhost".to_string()));
        assert!(matches!(cmd.source_type, ToolSourceType::Plugin));
        // The canonical registry id must survive resolution intact — not be
        // reconstructed lossily downstream as `plugin:ping`.
        assert_eq!(cmd.tool_id, "plugin:diagnostics:ping");
        // Execution must target the canonical registry id, not a mangled MCP id.
        match cmd.context {
            CommandContext::Builtin { tool_name } => {
                assert_eq!(tool_name, "plugin:diagnostics:ping");
            }
            other => panic!("expected Builtin (direct-tool) context, got {other:?}"),
        }
    }

    /// Face ④ of `extension::visibility`: the catalog row is the one object
    /// every slash surface shares, so the owner recorded on it (`Plugin`, a
    /// plugin-registered `Skill`, or a plugin-declared MCP server) must
    /// survive resolution onto the
    /// `ParsedCommand` the mode serializer reads. A skill nobody owns says so
    /// with `None`, never with an empty string.
    #[tokio::test]
    async fn parse_async_records_the_owning_plugin_for_plugin_owned_entries() {
        use crate::tool_metadata::{ToolSource, UnifiedTool};
        let catalog = Arc::new(ToolCatalog::new());
        for (id, name, source) in [
            (
                "skill:proj:cmd",
                "proj:cmd",
                ToolSource::Skill {
                    id: "proj:cmd".into(),
                    plugin_id: Some("proj".into()),
                },
            ),
            (
                "plugin:diag:ping",
                "ping",
                ToolSource::Plugin {
                    plugin_id: "diag".into(),
                },
            ),
            (
                "skill:plain",
                "plain",
                ToolSource::Skill {
                    id: "plain".into(),
                    plugin_id: None,
                },
            ),
            (
                "mcp:plugin:proj/srv:srv__t",
                "srv__t",
                ToolSource::Mcp {
                    server: "plugin:proj/srv".into(),
                },
            ),
            (
                "mcp:github:gh__t",
                "gh__t",
                ToolSource::Mcp {
                    server: "github".into(),
                },
            ),
        ] {
            catalog
                .register_with_conflict_resolution(UnifiedTool::new(id, name, "d", source))
                .await;
        }
        let parser = CommandParser::new(Arc::clone(&catalog));
        assert_eq!(
            parser
                .parse_async("/proj:cmd x")
                .await
                .unwrap()
                .owning_plugin
                .as_deref(),
            Some("proj")
        );
        assert_eq!(
            parser
                .parse_async("/ping")
                .await
                .unwrap()
                .owning_plugin
                .as_deref(),
            Some("diag")
        );
        assert_eq!(
            parser.parse_async("/plain").await.unwrap().owning_plugin,
            None
        );
        // A plugin-declared MCP server's tool carries its plugin onto the
        // mode JSON, so the fast path's `slash_owner_admits` judges it.
        assert_eq!(
            parser
                .parse_async("/srv__t")
                .await
                .unwrap()
                .owning_plugin
                .as_deref(),
            Some("proj")
        );
        assert_eq!(
            parser.parse_async("/gh__t").await.unwrap().owning_plugin,
            None
        );
    }

    /// The borrowed accessor is the parser's ONLY catalog handle: it must hand
    /// back the very catalog the parser was built with, so every slash
    /// surface resolves against ONE registry. (The `Arc`-cloning accessor is
    /// deliberately gone — a second owner of the catalog is exactly how two
    /// surfaces drift apart on what `/foo` means.)
    #[test]
    fn tool_registry_hands_back_the_parsers_own_catalog() {
        let registry = create_test_registry();
        let parser = CommandParser::new(Arc::clone(&registry));
        assert!(std::ptr::eq(parser.tool_registry(), registry.as_ref()));
    }
}
