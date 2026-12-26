//! Slash command resolution and fast-path execution.
//!
//! Extracted from `engine.rs` to keep the main execution engine focused
//! on lifecycle orchestration.

use std::collections::HashMap;

use tracing::info;

use crate::sync_primitives::Arc;

use super::{turn_mode::ResolvedMode, ExecutionError, RunRequest};
use crate::gateway::agent_instance::AgentInstance;
use crate::gateway::event_emitter::{EventEmitter, StreamEvent};
use crate::gateway::execution_adapter::ChatRunCancellation;
use crate::gateway::handoff::AdmittedTurn;

use crate::executor::ToolRegistry;
use crate::thinker::ProviderRegistry as ThinkerProviderRegistry;

use super::engine::ExecutionEngine;

fn direct_model_command(
    request: &RunRequest,
    mode: &serde_json::Value,
) -> Option<(String, String)> {
    if mode["tool_id"] != "select_model"
        || mode["source"] != "slash_command"
        || mode["catalog_command_id"] != "builtin:select_model"
        || !super::is_human_turn(request)
    {
        return None;
    }
    let (command, model) = request.input.trim().split_once(char::is_whitespace)?;
    let model = model.trim();
    (matches!(command, "/model" | "/select_model") && mode["args"] == model)
        .then(|| (request.session_key.to_key_string(), model.to_owned()))
}

/// The tool owner runs on its own task. Stopping the run must not drop an
/// in-flight delivery or infer rollback from cancellation of the join handle.
async fn await_compact_owner<T>(
    execution: impl std::future::Future<Output = Result<T, ExecutionError>>,
    interrupt: impl std::future::Future<Output = ExecutionError>,
    cancel: tokio_util::sync::CancellationToken,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<aleph_protocol::events::ContextProgress>,
    emitter: &impl EventEmitter,
    run_id: &str,
    grace: std::time::Duration,
) -> Result<T, ExecutionError> {
    use aleph_protocol::events::{ContextProgressPhase as Phase, ContextProgressReason as Reason};
    let send = |progress| {
        emitter.emit(StreamEvent::AgentTrace {
            run_id: run_id.to_owned(),
            seq: emitter.next_seq(),
            event: aleph_protocol::AgentTraceEvent::ContextProgress { progress },
        })
    };
    let terminal = |phase| !matches!(phase, Phase::Queued | Phase::Running);
    let mut active = None;
    let result = {
        let drain = async {
            while let Some(progress) = rx.recv().await {
                let finished = terminal(progress.phase);
                // Once terminal delivery starts, retrying could duplicate a frame
                // already accepted by the transport. Keep polling this same send.
                active = (!finished).then(|| progress.clone());
                let _ = send(progress).await;
                if finished {
                    break;
                }
            }
        };
        tokio::pin!(drain, interrupt);
        let mut drained = false;
        let mut result = {
            tokio::pin!(execution);
            loop {
                tokio::select! {
                    biased;
                    error = &mut interrupt => {
                        cancel.cancel();
                        break Err(error);
                    }
                    result = &mut execution => break result,
                    _ = &mut drain, if !drained => drained = true,
                }
            }
        };
        // A completed owner can leave a send in flight. Only interruption or
        // owner failure bounds the remaining delivery time.
        if !drained && result.is_ok() {
            tokio::select! {
                biased;
                error = &mut interrupt => {
                    cancel.cancel();
                    result = Err(error);
                }
                _ = &mut drain => drained = true,
            }
        }
        if !drained {
            let _ = tokio::time::timeout(grace, &mut drain).await;
        }
        result
    };
    if let Some(mut progress) = active {
        // A slow intermediate delivery may have consumed the grace period
        // while the real receipt was already waiting behind it.
        rx.close();
        progress.phase = Phase::Failed;
        progress.reason = Some(Reason::Unavailable);
        while let Ok(buffered) = rx.try_recv() {
            if terminal(buffered.phase) {
                progress = buffered;
                break;
            }
        }
        let _ = tokio::time::timeout(grace, send(progress)).await;
    }
    result
}

fn session_write_failed(error: crate::session::SessionError) -> ExecutionError {
    ExecutionError::Failed(format!("session log write failed: {error}"))
}

// Shorthand slash aliases live in the tool-metadata layer
// (`crate::tool_metadata::aliases`) as the single source shared by the inbound
// router's namespace check and the `ToolCatalog` discovery seed. Re-exported
// here so existing `gateway::execution_engine::{is_shorthand_alias}` call
// sites keep resolving.
//
// `resolve_shorthand` used to be re-exported alongside it, for a hand-rolled
// alias pass in this module's resolver. That pass is gone: the resolver now
// goes through `ToolCatalog::find_best_match`, whose alias tier is seeded from
// this same `SHORTHAND_ALIASES` table (via `shorthand_aliases_for`) and which
// additionally handles multi-word command paths and `.`/`_` leniency.
pub(crate) use crate::tool_metadata::aliases::is_shorthand_alias;

/// Slash tools whose first continuation still depends on the post-run hook.
pub(crate) fn is_continuation_driven_slash(name: &str) -> bool {
    name == "goal"
}

/// Stamp `BTW_METADATA_KEY` into `metadata` if `input` is a side question.
///
/// Free-standing and parser-free on purpose. `try_resolve_slash_command`
/// returns `None` whenever the shared `CommandParser` cell is empty, and a
/// side question that silently degraded to a normal turn under that condition
/// would run at the session's real tier with the main session's key — the
/// two failures this feature exists to prevent, in the one configuration
/// where nobody would notice: a test-constructed `ExecutionEngine` that
/// never called `with_command_parser_cell`. Genuine Simulated boot does not
/// reach this code at all — it runs `SimpleExecutionEngine`, a different
/// type with no `command_parser` field and no `stamp_slash_mode`.
///
/// Called unconditionally from the top of `execute.rs`'s `execute()`,
/// before `admit_run` — not gated on `SLASH_COMMAND_MODE_KEY`. That key
/// answers a different question (did `/foo` resolve to a command); a
/// request a channel's shared parser has already resolved must still be
/// checked for `/btw`.
pub(crate) fn stamp_btw(input: &str, metadata: &mut HashMap<String, String>) {
    use crate::gateway::btw::{BtwTurn, BTW_METADATA_KEY, PROMOTE_STAMP};
    if metadata.contains_key(BTW_METADATA_KEY) {
        return;
    }
    if let Some(turn) = BtwTurn::resolve(input) {
        metadata.insert(
            BTW_METADATA_KEY.to_string(),
            if turn.promote {
                // The sentinel, from its owner — `btw::is_promote` reads it
                // back, and a second literal here is how the two ends drift.
                PROMOTE_STAMP.to_string()
            } else {
                turn.question
            },
        );
    }
}

impl<P: ThinkerProviderRegistry + 'static, R: ToolRegistry + 'static> ExecutionEngine<P, R> {
    /// Stamp `SLASH_COMMAND_MODE_KEY` into `metadata` if `input` is a slash
    /// command. Idempotent: an already-stamped request is left alone.
    ///
    /// **Call this before the request enters the busy wait lane.**
    /// `steering::carries_more_than_text` reads this key to decide that a
    /// slash command must be redelivered as its own run rather than folded
    /// into a running sibling as plain steering text. A surface that stamps
    /// only inside `execute()` — i.e. after the lane gate — therefore has
    /// every slash command silently swallowed whenever a run is already in
    /// flight: the text lands in the transcript, the loop reads it as an
    /// interjection, and the client gets no events and no error.
    ///
    /// **This is the human-facing stamp** — the `chat.send` / `agent.run`
    /// handlers' — so a mode it stamps is marked as typed by a person
    /// (`slash_skill_scope::mark_typed`), which a `/skill`'s pre-grant
    /// requires. `execute()`'s safety net, which stamps text other producers
    /// put in a request, calls `Self::stamp_slash_mode_unattested` instead.
    pub async fn stamp_slash_mode(&self, input: &str, metadata: &mut HashMap<String, String>) {
        self.stamp_slash_mode_in_workspace(input, metadata, None, "main")
            .await;
    }

    pub async fn stamp_slash_mode_in_workspace(
        &self,
        input: &str,
        metadata: &mut HashMap<String, String>,
        workspace: Option<&std::path::Path>,
        agent: &str,
    ) {
        if self
            .stamp_mode(input, metadata, workspace, Some(agent))
            .await
        {
            super::slash_skill_scope::mark_typed(metadata);
        }
    }

    /// [`Self::stamp_slash_mode`] without the typed marker: `execute()`'s
    /// safety net, for producers that never pass through a handler — cron,
    /// heartbeat, team dispatch, `sessions_send`, A2A, the OpenAI shim,
    /// goal/loop continuations. None of their text is a person typing `/foo`.
    pub(super) async fn stamp_slash_mode_unattested(
        &self,
        input: &str,
        metadata: &mut HashMap<String, String>,
        workspace: Option<&std::path::Path>,
    ) {
        self.stamp_mode(input, metadata, workspace, None).await;
    }

    /// Stamp `/btw` and the slash mode; `true` when this call stamped the
    /// mode (an already-stamped request is left alone).
    async fn stamp_mode(
        &self,
        input: &str,
        metadata: &mut HashMap<String, String>,
        workspace: Option<&std::path::Path>,
        typed_agent: Option<&str>,
    ) -> bool {
        // Side questions first: they are resolved without the command parser,
        // and they must be stamped even when the parser cell is empty.
        stamp_btw(input, metadata);
        if metadata.contains_key(crate::gateway::inbound_router::SLASH_COMMAND_MODE_KEY) {
            return false;
        }
        let Some(mode_json) = self
            .try_resolve_slash_command(input, workspace, typed_agent)
            .await
        else {
            return false;
        };
        metadata.insert(
            crate::gateway::inbound_router::SLASH_COMMAND_MODE_KEY.to_string(),
            mode_json,
        );
        true
    }

    /// Resolve a `/command args` input to the slash-command mode JSON.
    ///
    /// Delegates to the one [`CommandParser`](crate::command::CommandParser)
    /// every surface shares, then to
    /// [`serialize_parsed_command`](crate::gateway::inbound_router::serialize_parsed_command)
    /// — the single producer of that JSON.
    ///
    /// This used to be a bespoke `tool_registry.get_tool()` lookup that could
    /// only ever emit `type: "direct_tool"`, while the router emitted four
    /// kinds. Any surface that fell back to it therefore lost skills, MCP
    /// tools and custom commands *silently*: `/my-skill` resolved to nothing,
    /// so it reached the model as literal text with no `allowed_tools`
    /// narrowing and no recorded use. `agent.run` — i.e.
    /// the TUI — was that surface.
    ///
    /// Returns `None` when the parser cell is still empty — a
    /// test-constructed engine that never called `with_command_parser_cell`
    /// (genuine Simulated boot runs `SimpleExecutionEngine` instead, which
    /// has no `command_parser` field and never calls this function at all).
    /// Deliberately *not* a degraded second derivation: resolving `/foo` a
    /// different way is the drift this convergence removes.
    pub(super) async fn try_resolve_slash_command(
        &self,
        input: &str,
        workspace: Option<&std::path::Path>,
        typed_agent: Option<&str>,
    ) -> Option<String> {
        let trimmed = input.trim();
        if !trimmed.starts_with('/') {
            return None;
        }

        if matches!(
            crate::workflow::admission::parse_command(trimmed),
            Ok(Some(crate::workflow::admission::WorkflowCommand::Request(
                _
            )))
        ) {
            // Let the normal agent propose a one-off graph. Its eventual tool
            // call must still pass the independent intent and plan checks.
            return None;
        }
        let parser = self.command_parser.read().await.clone()?;
        let parsed = match parser.parse_in_workspace(trimmed, workspace).await {
            Some(parsed) => parsed,
            None => {
                parser
                    .resolve_provider_skill(trimmed, workspace, typed_agent?)
                    .await?
            }
        };

        let mode_json = crate::gateway::inbound_router::serialize_parsed_command(&parsed)?;
        info!(
            "[Engine] Slash command resolved: /{} ({:?})",
            parsed.command_name, parsed.source_type
        );
        Some(mode_json)
    }

    /// Execute a slash command directly, bypassing the full agent loop.
    ///
    /// This is the L0 fast path: parse the serialized execution mode from metadata,
    /// call the tool via the tool registry, and stream the result back.
    /// Falls back to an error if the tool is not found or execution fails.
    pub(super) async fn execute_slash_command_fast_path<E: EventEmitter + Send + Sync + 'static>(
        &self,
        run_id: &str,
        mode_json: &str,
        request: &RunRequest,
        agent: Arc<AgentInstance>,
        emitter: Arc<E>,
        chat_cancellation: Option<&ChatRunCancellation>,
    ) -> Result<(String, ResolvedMode), ExecutionError> {
        // Deliberately NO per-run write to the shared `ToolContextHandle`: the
        // per-run `FsScope` published around the tool call below (the
        // `with_fs_scope` wrapper) carries this run's workspace artifact dir and
        // is preferred over the handle at path resolution, so a write here would
        // be a redundant cross-run mutation of a shared anchor.
        let mode: serde_json::Value = serde_json::from_str(mode_json)
            .map_err(|e| ExecutionError::Failed(format!("Invalid slash command metadata: {e}")))?;

        // Face ④ of `extension::visibility`: whichever surface stamped this
        // mode (Panel/CLI resolver, channel router, TUI), the owner it names
        // is judged here, once, against the request's own project. No
        // installed extension manager ⇒ unknown owner ⇒ refused.
        let visibility = crate::extension::visibility::VisibilityCtx {
            project_root: request
                .workspace_path()
                .map(crate::extension::visibility::canonical_root),
        };
        crate::extension::visibility::slash_owner_admits(
            &mode,
            &visibility,
            crate::extension::visibility::manager_backed_owner_visible(),
        )
        .map_err(ExecutionError::Failed)?;

        let mode_type = mode["type"].as_str().unwrap_or("");
        if mode_type == "disabled" {
            let name = mode["command_name"].as_str().unwrap_or("command");
            return Err(ExecutionError::Failed(format!("/{name} is disabled")));
        }
        if let Some(id) = mode["catalog_command_id"].as_str() {
            let parser =
                self.command_parser.read().await.clone().ok_or_else(|| {
                    ExecutionError::Failed("Command catalogue is unavailable".into())
                })?;
            if !parser.tool_registry().command_is_enabled(id).await {
                return Err(ExecutionError::Failed(format!("Command {id} is disabled")));
            }
        }

        info!(
            run_id = %run_id,
            mode_type = %mode_type,
            "Slash command fast path executing"
        );

        match mode_type {
            "direct_tool" => {
                // The log the dispatch is journaled into: the process-wide
                // slot's handle. Resolved HERE, in the dispatcher, so the one
                // arm that executes anything takes the service as a parameter
                // — which is what lets a test hand it a refusing one and prove
                // the tool does not run over an unrecorded dispatch.
                let session = crate::session::service::global_session_service();
                self.execute_direct_tool(
                    run_id,
                    &mode,
                    request,
                    &agent,
                    emitter,
                    session,
                    chat_cancellation,
                )
                .await
            }

            "skill" => {
                let skill_name = mode["display_name"].as_str().unwrap_or("skill");
                if mode.get("provider_selection").is_some()
                    && mode
                        .get("provider_admitted")
                        .and_then(serde_json::Value::as_bool)
                        != Some(true)
                {
                    return Err(ExecutionError::Failed(format!(
                        "Skill '{skill_name}' changed or is unavailable"
                    )));
                }
                // Provider selections recorded use from the admitted manifest.
                // Retain the legacy usage path for registered commands.
                let legacy_id = mode["skill_id"]
                    .as_str()
                    .filter(|id| !id.is_empty() && mode.get("provider_selection").is_none());
                if let (Some(id), Some(mgr)) =
                    (legacy_id, crate::extension::try_extension_manager())
                {
                    let id = crate::domain::skill::SkillId::from(id);
                    let skills = mgr.skill_system();
                    if let Some(manifest) = skills.get_skill(&id).await {
                        if !crate::skill::provider::is_enabled(manifest.metadata()).await {
                            return Err(ExecutionError::Failed(format!("Skill {id} is disabled")));
                        }
                        skills.record_use(&id).await;
                    }
                }
                // Fall through to the full agent loop: there is no
                // deterministic "run the skill" step to take here. A SKILL's
                // *description* is already in front of the model via the
                // `<available_skills>` block
                // (`thinker::layers::skill_instructions`); its *body* is
                // reachable only through the always-resident `skill_read`
                // tool, which the model calls itself. A plugin COMMAND is
                // admitted by `execute.rs` on this `Fallthrough`
                // (`slash_command_body::admit`, after the owner gate above);
                // its body is rendered by the run loop, after the turn-start
                // hooks, into its transient blocks. The mode JSON's
                // `allowed_tools` was already lifted by `execute.rs`
                // (`slash_skill_pregrant::split`): a command's into the
                // restriction the loop intersects, a skill's into this
                // turn's pre-grant.
                Err(ExecutionError::Fallthrough {
                    reason: format!("skill '{skill_name}'"),
                })
            }

            "mcp_server" => {
                let server = mode["server_name"]
                    .as_str()
                    .ok_or_else(|| ExecutionError::Failed("Missing MCP server".into()))?;
                let parser = self.command_parser.read().await.clone().ok_or_else(|| {
                    ExecutionError::Failed("Command catalogue is unavailable".into())
                })?;
                let catalog = parser.tool_registry();
                let visible = super::tool_service_builder::visible_mcp_servers(
                    visibility.clone(),
                    crate::extension::try_extension_manager().cloned(),
                );
                let access = crate::extension::plugin_target::PluginAccess::Scoped(visibility);
                if !visible(server)
                    || !catalog
                        .command_mcp()
                        .is_some_and(|manager| manager.server_in_scope(server, &access))
                    || !catalog.mcp_command_enabled(server).await
                {
                    return Err(ExecutionError::Failed(format!(
                        "MCP server {server} is unavailable"
                    )));
                }
                let permissions = self.resolve_turn_permissions(request, &agent).await;
                let registry =
                    super::tool_service_builder::mcp_tool_registry().ok_or_else(|| {
                        ExecutionError::Failed("MCP tool catalogue is unavailable".into())
                    })?;
                let entries = registry.entries_snapshot();
                let mut names: Vec<&str> = entries
                    .iter()
                    .filter(|(name, entry)| {
                        matches!(&entry.descriptor.source,
                            crate::tools::service::ToolSource::Mcp { server_id } if server_id == server)
                            && agent.is_tool_allowed(name)
                            && crate::gateway::mcp_face::discovery_allowed(
                                name,
                                Some(&entry.descriptor),
                                permissions.tier,
                                permissions.explicit.as_ref().map(|explicit| &explicit.policy),
                            )
                    })
                    .map(|(name, _)| name.as_str())
                    .collect();
                let response = if names.is_empty() {
                    format!("MCP server {server} has no tools available in this session.")
                } else {
                    names.sort_unstable();
                    format!("Tools available from {server}\n{}", names.join("\n"))
                };
                Ok((response, ResolvedMode::default()))
            }

            "mcp" => {
                // MCP tools cannot run on the L0 fast path: it dispatches
                // through `BuiltinToolRegistry`, which only knows builtin +
                // plugin tools and holds no MCP client handle. The sole place an
                // MCP tool actually executes is the full agent loop, where
                // `McpRegistryTool` / `ScopedToolService` carry the live
                // transport. So fall through — exactly like `skill` / `custom` —
                // and let the LLM invoke the loop-visible MCP tool from the
                // original `/<tool> <args>` input.
                //
                // (Previously this arm called a deterministic `execute_mcp_tool`
                // that built a `mcp__<server>_<tool>` name and handed it to
                // `BuiltinToolRegistry::execute_tool`, which has no MCP arm — so
                // every MCP slash command hard-failed with "Unknown tool" and
                // never reached the loop that could serve it.)
                let server = mode["server_name"].as_str().unwrap_or("mcp");
                let parser = self.command_parser.read().await.clone().ok_or_else(|| {
                    ExecutionError::Failed("Command catalogue is unavailable".into())
                })?;
                let catalog = parser.tool_registry();
                let access = crate::extension::plugin_target::PluginAccess::Scoped(visibility);
                if !catalog.mcp_command_enabled(server).await
                    || !catalog
                        .command_mcp()
                        .is_some_and(|manager| manager.server_in_scope(server, &access))
                {
                    return Err(ExecutionError::Failed(format!(
                        "MCP server {server} is unavailable"
                    )));
                }
                Err(ExecutionError::Fallthrough {
                    reason: format!("mcp command '{server}'"),
                })
            }

            "custom" => {
                // Custom commands need LLM with a custom system prompt — fall through
                Err(ExecutionError::Fallthrough {
                    reason: "custom command".to_string(),
                })
            }

            _ => Err(ExecutionError::Failed(format!(
                "Unknown slash command type: {mode_type}"
            ))),
        }
    }

    /// Execute a direct tool slash command (e.g. /search, /bash).
    ///
    /// The fast path dispatches through the raw [`ToolRegistry`], which holds
    /// none of the loop's gates. Anything the loop would gate must therefore
    /// NOT run here — see [`Self::slash_gate_reason`].
    ///
    /// `session` is the log the dispatch is journaled into (§5.3): the
    /// process-wide slot's handle in production, resolved by the dispatch
    /// table above; a double in tests. The tool runs only with a live log.
    /// `pub(super)` for exactly that second caller: `execution_engine::tests`
    /// hands in a refusing service and asserts the registry saw nothing.
    pub(super) async fn execute_direct_tool<E: EventEmitter + Send + Sync + 'static>(
        &self,
        run_id: &str,
        mode: &serde_json::Value,
        request: &RunRequest,
        agent: &AgentInstance,
        emitter: Arc<E>,
        session: Option<Arc<dyn crate::session::service::SessionService>>,
        chat_cancellation: Option<&ChatRunCancellation>,
    ) -> Result<(String, ResolvedMode), ExecutionError> {
        let tool_id = mode["tool_id"]
            .as_str()
            .ok_or_else(|| ExecutionError::Failed("Missing tool_id".to_string()))?;
        let args_str = mode["args"].as_str().unwrap_or("");

        let direct_model = direct_model_command(request, mode);
        let launch_tool = matches!(tool_id, "workflow" | "loop" | "swarm");
        let verified_slash = launch_tool
            && mode["source"] == "slash_command"
            && mode["catalog_command_id"] == format!("builtin:{tool_id}")
            && request
                .input
                .trim()
                .split_once(char::is_whitespace)
                .is_some_and(|(name, args)| {
                    name == format!("/{tool_id}") && args.trim() == args_str.trim()
                });
        // Build tool arguments — map slash command args to the
        // correct field names for each tool's expected schema.
        let arguments = build_tool_arguments(tool_id, args_str, &request.input)
            .map_err(ExecutionError::Failed)?;

        // Fail closed: a gated call leaves the fast path entirely rather than
        // running ungated here. A call that may run gets the envelope the
        // gate resolved, frozen onto the run marker below.
        let (mut envelope, turn) = match self
            .slash_gate_reason(tool_id, &arguments, request, run_id, agent)
            .await
        {
            Ok(envelope) => envelope,
            Err(reason) => return Err(ExecutionError::Fallthrough { reason }),
        };
        let mode = self.resolve_turn_mode(request).await?.direct()?;
        envelope.session_mode = Some(mode.id().into());

        let svc = session.ok_or_else(|| {
            ExecutionError::Failed("session service is unavailable before tool dispatch".into())
        })?;
        let directory = crate::gateway::busy_queue::validated_directory(request)?;
        let selected = directory
            .as_ref()
            .is_some_and(|binding| binding.selection.is_some());
        let mut journal = super::fast_path::FastPathJournal::new_with_telecom_public(
            svc.clone(),
            request.session_key.clone(),
            tool_id,
            request.telecom_public.as_ref(),
        );
        journal.workspace_evidence = Some(crate::gateway::busy_queue::workspace_evidence(request));
        let mut admitted = AdmittedTurn::capture(run_id, &request.session_key);
        if let Some(turn) = &mut admitted {
            turn.seed_turn_id = Some(journal.turn_id);
            let mut proof = turn.run_handoff();
            proof.input = crate::session::events::HandoffInput::FastCommand;
            envelope.handoff = Some(proof);
        }
        if (launch_tool || admitted.is_some()) && super::is_human_turn(request) {
            envelope.human_turn_id = Some(journal.turn_id);
        }
        if admitted.is_some() || chat_cancellation.is_some() || launch_tool {
            journal.run_id = run_id.to_owned();
        }
        let (_, execution_journal) = journal
            .open(
                request.input.clone(),
                crate::scope::room_author_from_metadata(&request.metadata),
                envelope,
                arguments.clone(),
            )
            .await
            .map_err(session_write_failed)?;

        // Emit reasoning event
        let _ = emitter
            .emit(StreamEvent::Reasoning {
                run_id: run_id.to_string(),
                seq: emitter.next_seq(),
                content: format!("Executing /{tool_id} ..."),
                is_complete: true,
            })
            .await;

        // Resolve the same file root as the ordinary loop before spawning the owner.
        let fs_scope = crate::tools::fs_scope::FsScope::for_run(
            &super::run_loop::run_workspace(request, agent),
            selected,
        );
        let registry = self.tool_registry.clone();
        let policy = self.capability_policy.clone();
        let name = tool_id.to_owned();
        let direct_model = direct_model.map(|(session, model)| {
            crate::builtin_tools::select_model::DirectModelCommand {
                session,
                model,
                provider: None,
                identity: crate::approval::CallIdentity {
                    turn_id: journal.turn_id,
                    call_id: journal.call_id.clone(),
                },
            }
        });
        if direct_model.is_some() {
            self.rehydrate_turn_model_pin(request).await;
        }
        let scoped_request = (selected
            || direct_model.is_some()
            || matches!(
                tool_id,
                "cron_manage"
                    | "loop"
                    | "workflow"
                    | "swarm"
                    | "session_compact"
                    | "session_decompress"
                    | "context_status"
                    | "ctx_search"
            ))
        .then(|| request.clone());
        let owner_cancel = tokio_util::sync::CancellationToken::new();
        let grant = super::LiveUserTurn::grant(request);
        let workflow_parent = verified_slash
            .then(|| {
                crate::workflow::launch::ParentTurn::from_request(
                    request,
                    run_id,
                    true,
                    owner_cancel.clone(),
                    agent.session_store(),
                    svc,
                    self.orchestrator
                        .get()
                        .and_then(|o| o.agent_registry.clone()),
                )
            })
            .flatten();
        let _cancel_on_drop = owner_cancel.clone().drop_guard();
        let context_scope = matches!(
            tool_id,
            "session_compact" | "session_decompress" | "context_status" | "ctx_search"
        )
        .then(|| {
            (
                request.session_key.to_key_string(),
                owner_cancel.child_token(),
            )
        });
        let (progress_tx, progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let owner_run = run_id.to_owned();
        let progress_run = run_id.to_owned();
        let compact_cancel = owner_cancel.clone();
        let execution = async move {
            let owner = crate::tools::fs_scope::with_fs_scope(Some(fs_scope), async move {
                execution_journal
                    .invoke_registry(registry.as_ref(), &name, arguments, || {
                        if owner_cancel.is_cancelled() {
                            return Err(crate::tools::service::ToolError::Cancelled {
                                name: name.clone(),
                            });
                        }
                        Self::check_fast_path_capability(policy.as_deref(), &name).map_err(
                            |reason| crate::tools::service::ToolError::PermissionDenied {
                                name: name.clone(),
                                reason,
                            },
                        )
                    })
                    .await
            });
            let owner =
                crate::builtin_tools::select_model::DIRECT_MODEL_COMMAND.scope(direct_model, owner);
            let owner = crate::tools::turn_context::USER_GRANT.scope(grant, owner);
            let owner = async move {
                if let Some((key, cancel)) = context_scope {
                    let fabric = crate::extension::try_extension_manager().map(|manager| {
                        std::sync::Arc::new(
                            crate::context::fabric::ContextFabric::builder(
                                manager.plugin_registry_handle(),
                            )
                            .handler_resolver(manager.context_handler_resolver())
                            .build(),
                        )
                    });
                    crate::context::compact::progress::scope(
                        key.clone(),
                        progress_run,
                        move |progress| {
                            let _ = progress_tx.send(progress);
                        },
                        crate::context::fabric::tool_admission::with_tool_admission(
                            fabric, key, cancel, owner,
                        ),
                    )
                    .await
                } else {
                    owner.await
                }
            };
            let owner = crate::tools::turn_context::TURN_SESSION_MODE.scope(mode, owner);
            let owner = crate::workflow::launch::PARENT.scope(workflow_parent, owner);
            let owner = AdmittedTurn::scope(admitted, owner_run, owner);
            let task = if let Some(request) = scoped_request {
                // These controls read the caller scope and delivery route on the owner task.
                tokio::spawn(crate::memory::runtime::carry(Box::pin(async move {
                    let root = request.workspace_path().map(std::path::Path::to_path_buf);
                    let workspace = request.workspace_override.clone();
                    super::run_loop::with_request_scope(
                        &request,
                        Box::pin(crate::tools::turn_context::TURN_CONTEXT.scope(
                            turn,
                            crate::projects::with_directory_binding(
                                root,
                                directory,
                                crate::sandbox::context::with_exec_workspace_binding(
                                    workspace,
                                    Box::pin(owner),
                                ),
                            ),
                        )),
                    )
                    .await
                })))
            } else {
                tokio::spawn(crate::memory::runtime::carry(Box::pin(owner)))
            };
            task.await.map_err(|_| {
                ExecutionError::Failed(
                    "tool execution owner ended before reporting its result".into(),
                )
            })
        };

        let deadline = request.timeout_secs.map(|timeout_secs| {
            std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs)
        });

        // The run's own cancellation token. `ExecutionEngine::cancel` marks
        // it for every stop, so this dispatch observes `/stop` the same way
        // the agent loop does. A run that is already gone cannot be
        // cancelled any more, and then the deadline below is the only bound.
        let run_cancel_token = {
            let runs = self.active_runs.read().await;
            runs.get(run_id)
                .map(|run| run.cancel_token.clone())
                .or_else(|| chat_cancellation.map(ChatRunCancellation::token))
        };

        let interrupt = async {
            tokio::select! {
                biased;
                _ = async {
                    match run_cancel_token.as_ref() {
                        Some(token) => token.cancelled().await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    ExecutionError::Cancelled
                }
                _ = async {
                    if let Some(dl) = deadline {
                        let now = std::time::Instant::now();
                        if dl > now {
                            tokio::time::sleep(dl - now).await;
                        }
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    ExecutionError::Timeout
                }
            }
        };
        let result = if tool_id == "session_compact" {
            await_compact_owner(
                execution,
                interrupt,
                compact_cancel,
                progress_rx,
                emitter.as_ref(),
                run_id,
                super::helpers::TERMINAL_DRAIN_GRACE,
            )
            .await
        } else {
            tokio::select! {
                biased;
                error = interrupt => Err(error),
                result = execution => result,
            }
        };

        let result = match result {
            Ok(result) => result.map_err(session_write_failed)?,
            Err(error) => {
                if let Some(cancellation) = chat_cancellation {
                    let stopped = cancellation.begin_terminal_commit().is_err();
                    if stopped || matches!(error, ExecutionError::Cancelled) {
                        journal
                            .close_cancelled(None)
                            .await
                            .map_err(session_write_failed)?;
                        return Err(ExecutionError::Cancelled);
                    }
                }
                return Err(error);
            }
        };

        match result {
            Ok(result) => {
                // Settle any `_media` the tool declared into BOTH lanes — the
                // artifact store (workspace pane) and this run's channel
                // delivery buffer. This fast path never touches
                // `ScopedToolService`, where the harvest normally hangs, and it
                // never enters the run-loop scope that publishes the buffer as
                // a task-local, so it hands its own `RunRequest`'s buffer over
                // explicitly. Best-effort by construction: the harvest swallows
                // its own failures and cannot fail the command.
                // The failures it returns are dropped on purpose: a slash
                // command has no model turn to correct anything in, and its own
                // response text is already on its way to the user. They are
                // logged inside the harvest.
                // This path wraps the execution in no wall clock of its own, so
                // without a deadline the harvest here is genuinely unbounded —
                // up to `MAX_MEDIA_PER_RUN` fetches of 60 s in front of a user
                // who is watching a `/image` finish. The bound comes from the
                // same `tools::budget` the agent-loop chokepoint's timeout is
                // built from, so "how long may this tool take" keeps one answer
                // across both entry points.
                let deadline = std::time::Instant::now()
                    + std::time::Duration::from_millis(
                        crate::tools::budget::resolve_tool_budget_ms(tool_id, None),
                    );
                let session_key = request.session_key.to_key_string();
                let harvest = crate::tools::scoped::artifact_harvest::harvest_media_for_session(
                    tool_id,
                    &result,
                    &session_key,
                    Some(run_id),
                    Some(&request.pending_media),
                    deadline,
                );
                if let Some(cancellation) = chat_cancellation {
                    let token = run_cancel_token.unwrap_or_else(|| cancellation.token());
                    tokio::select! {
                        biased;
                        _ = token.cancelled() => {},
                        _ = harvest => {},
                    }
                    // Harvest is not a terminal commit. A stop here preserves
                    // the observed tool result, not a successful assistant turn.
                    let already_cancelled = token.is_cancelled();
                    let stopped = cancellation.begin_terminal_commit().is_err();
                    if already_cancelled || stopped {
                        journal
                            .close_cancelled(Some(Ok(result)))
                            .await
                            .map_err(session_write_failed)?;
                        return Err(ExecutionError::Cancelled);
                    }
                } else {
                    let _ = harvest.await;
                }

                let response = extract_tool_response(&result);

                journal
                    .close_ok(result, response.clone())
                    .await
                    .map_err(session_write_failed)?;

                // Stream response
                let _ = emitter
                    .emit(StreamEvent::ResponseChunk {
                        run_id: run_id.to_string(),
                        seq: emitter.next_seq(),
                        delta: response.clone(),
                        full_text: String::new(),
                        chunk_index: 0,
                        is_final: true,
                        is_intermediate: false,
                    })
                    .await;

                Ok((response, ResolvedMode { mode, reason: None }))
            }
            Err(e) => {
                let msg = match e {
                    crate::tools::service::ToolError::Execution { cause, .. } => {
                        format!("Tool '{tool_id}' execution failed: {cause}")
                    }
                    other => format!("Tool '{tool_id}' execution failed: {other}"),
                };
                if let Some(cancellation) = chat_cancellation {
                    let already_cancelled = run_cancel_token
                        .as_ref()
                        .is_some_and(|token| token.is_cancelled());
                    let stopped = cancellation.begin_terminal_commit().is_err();
                    if already_cancelled || stopped {
                        journal
                            .close_cancelled(Some(Err(msg)))
                            .await
                            .map_err(session_write_failed)?;
                        return Err(ExecutionError::Cancelled);
                    }
                }
                let failed = ExecutionError::Failed(msg.clone());
                // The receipt carries the tool's failure; the reply row
                // carries the echo the user actually saw — `execute.rs` hands
                // `finalize_fast_path_error` this error's `Display`, which
                // prefixes "Execution failed: ", so the transcript must be
                // built from the same `Display` or it shows a different line.
                journal
                    .close_err(msg, format!("❌ {failed}"))
                    .await
                    .map_err(session_write_failed)?;
                Err(failed)
            }
        }
    }

    fn check_fast_path_capability(
        policy: Option<&crate::capability::policy::PolicyEngine>,
        name: &str,
    ) -> Result<(), String> {
        if policy.is_some_and(|policy| {
            policy.is_configured(&crate::capability::descriptor::CapabilityId {
                namespace: crate::capability::backend::TOOL_NAMESPACE.to_string(),
                name: name.to_string(),
            })
        }) {
            return Err(format!(
                "`/{name}` targets a configured capability and must use the guarded path"
            ));
        }
        Ok(())
    }

    /// Why this slash call may not take the fast path (`Err(reason)`), or the
    /// knob envelope it runs under when it may (`Ok`).
    ///
    /// The fast path is the one tool-dispatch surface with no approval
    /// transport, no `TurnContext` and no `ScopedToolService` — it calls
    /// `ToolRegistry::execute_tool` directly. So it cannot ENFORCE the gates;
    /// it can only decline. A gated call returns
    /// [`ExecutionError::Fallthrough`], which routes it into the full agent
    /// loop, where `ScopedToolService` re-evaluates it with the real tool facts
    /// and can raise the approval card, apply the operator gate, and deny.
    /// Capability is preserved; only the ungated shortcut is withdrawn.
    ///
    /// Every clause is a deterministic hard filter over declared metadata and a
    /// static role — no message-content inspection, no intent classification.
    ///
    /// The `Ok` value is the same [`RunEnvelopeSnapshot`] the harness bridge
    /// freezes onto its `RunStarted` (`runner_impl::run_envelope_snapshot`),
    /// built from the four knobs this gate already resolves — so the fast
    /// path's run marker names the tier / mode / think / memory it ran under
    /// with the same vocabulary, and a resume reads it the same way.
    ///
    /// [`RunEnvelopeSnapshot`]: crate::session::events::RunEnvelopeSnapshot
    async fn slash_gate_reason(
        &self,
        name: &str,
        arguments: &serde_json::Value,
        request: &RunRequest,
        run_id: &str,
        agent: &AgentInstance,
    ) -> Result<
        (
            crate::session::events::RunEnvelopeSnapshot,
            crate::tools::turn_context::TurnContext,
        ),
        String,
    > {
        use crate::config::types::policies::effective_permission;
        use crate::extension::PermissionAction;

        // `plan_gate` and `side_question` are both deliberately dropped: the
        // fast path enforces nothing (it only DECLINES the shortcut), and
        // neither `scratchpad` nor `subagent` — the only names the
        // side-question floor treats specially — is a registered direct-tool
        // command here. The full loop re-evaluates every dispatch with the
        // run's own `ScopedToolService`, which is where that floor actually
        // lives.
        let permissions = self.resolve_turn_permissions(request, agent).await;
        if matches!(name, "workflow" | "loop") {
            let scope = super::slash_skill_scope::from_metadata(&request.metadata);
            self.bind_workflow_context(request, run_id, agent, &permissions, scope.as_ref())
                .await;
        }
        let turn = permissions.turn_context(request, run_id, false);
        let super::turn_permissions::TurnPermissions {
            shell_policy: _,
            tier: exec_tier,
            explicit: tool_permissions,
            plan_gate: _,
            side_question: _,
        } = permissions;
        // The permissions resolver above persists a request-carried tier onto
        // the session as a side effect (stamp-on-carry). Its twins carry the
        // same contract, and a fast-path dispatch IS the turn: run every one of
        // them too (the fast path builds no tool surface and no prompt from
        // the values — they only go onto the run marker's envelope below) so
        // a knob riding a slash message is not silently dropped.
        //
        // "Every one of them" is load-bearing and was once "the mode and
        // think-level twins" — a count, written when there were three. The
        // memory twin landed as a fourth and inherited nothing: a client that
        // sent `{memory: "off"}` alongside a slash command had that pick
        // dropped on the floor, and the *next* ordinary turn resolved from the
        // session's stale stamp. Nothing errored; the knob simply appeared not
        // to stick. `every_stamp_on_carry_resolver_runs_on_the_fast_path`
        // derives the set from the modules that stamp rather than from this
        // list, so a fifth twin is a red test and not a rediscovery.
        let think = self.resolve_turn_think_level(request).await;
        let memory = self.resolve_turn_memory_mode(request).await;
        // A configured canonical capability belongs on the controlled path.
        Self::check_fast_path_capability(self.capability_policy.as_deref(), name)?;
        let caller_role = request.metadata.get("caller_role").map(String::as_str);
        let caller_is_operator = crate::tools::turn_context::role_is_operator(caller_role);

        // The same facts `ScopedToolService` builds: the fast path can only
        // reach builtin and plugin tools (MCP and skill modes fall through
        // above), so the name-keyed facts are the tier's real input, not a
        // fail-closed stand-in that would make every command fall through.
        let facts = super::turn_permissions::builtin_tool_facts(name);
        let permission = effective_permission(
            tool_permissions.as_ref().map(|explicit| &explicit.policy),
            Some(exec_tier),
            facts,
        );

        if permission != PermissionAction::Allow {
            return Err(format!(
                "`/{name}` resolves to {permission:?} under tier `{}`",
                exec_tier.id()
            ));
        }
        // The argument-keyed filter: `file_ops` hides `delete` behind the same
        // name as `list`, so no name-keyed rule can see it. Includes the floor
        // (`ExecTier::floor_asks_for_arguments`), which is why this clause
        // fires at `full` too — `/self_config` writing the approval settings
        // has to reach the gated path whatever the tier says.
        if exec_tier.asks_for_arguments(name, arguments) {
            return Err(format!(
                "`/{name}` arguments trip the tier's destructive filter or the \
                 gate-removal floor"
            ));
        }
        // Declared `requires_confirmation` gates at EVERY tier, including Full.
        if facts.requires_approval {
            return Err(format!("`/{name}` requires confirmation"));
        }
        if !caller_is_operator {
            // The config-tier gate (`method_authz`) and the untrusted-surface
            // hard floor. Both are scoped to non-operator callers by their own
            // contract — a Panel / CLI / loopback operator is never restricted
            // here, so their `/bash` keeps its fast path.
            if crate::gateway::method_authz::tool_requires_operator(name) {
                return Err(format!("`/{name}` requires an operator caller"));
            }
            if crate::security::dangerous_tools::is_dangerous_tool(name) {
                return Err(format!(
                    "`/{name}` is off-limits to untrusted surfaces by default"
                ));
            }
        }
        let envelope = crate::session::events::RunEnvelopeSnapshot {
            local_only: request.turn_envelope().local_only,
            // The `/btw` stamp, copied verbatim as `run_loop` does for a full
            // turn. On the shipped catalog this is always `None`: the channel
            // router claims `/btw` ahead of the parser, and no shipped command
            // word resolves as a side question (both pinned in
            // `btw_wire_tests`). But `stamp_slash_mode` stamps the key and
            // THEN asks the parser, so a user-installed tool named `btw`
            // would bring a stamped `/btw …` here — and the marker must
            // record what the run actually carried, not what the catalog
            // usually holds.
            btw: request
                .metadata
                .get(crate::gateway::btw::BTW_METADATA_KEY)
                .cloned(),
            // `allowed_tools` stays `None` and that is the truth: the `skill`
            // arm of the dispatcher above always falls through to the full
            // loop, and a `direct_tool` mode JSON carries no `allowed_tools`,
            // so no fast-path run ever executes under a command's tool
            // restriction. `model`
            // / `model_provider` stay `None` too: no LLM call on this path,
            // so the run served on no model — the reading `plan_resume`'s
            // "recorded no model" sentence names.
            ..crate::session::events::RunEnvelopeSnapshot::from_knobs(
                Some(exec_tier),
                None,
                think,
                Some(memory),
            )
        };
        Ok((envelope, turn))
    }
}

/// Build tool arguments from slash command args, mapping to the correct field
/// names for each tool's expected schema.
pub(crate) fn build_tool_arguments(
    tool_id: &str,
    args_str: &str,
    raw_input: &str,
) -> Result<serde_json::Value, String> {
    if matches!(tool_id, "workflow" | "swarm") {
        if let Some(command) = crate::tasks::coordination::launch::parse_run_command(raw_input)
            .map_err(|e| e.to_string())?
        {
            if let crate::tasks::coordination::launch::RunCommand::Workflow {
                name,
                team: None,
                input,
                args,
                role_mapping,
            } = &command
            {
                if role_mapping.is_empty() {
                    return Ok(
                        serde_json::json!({"action":"run","name":name,"input":input,"args":args}),
                    );
                }
            }
            return command.arguments().map_err(|e| e.to_string());
        }
        if tool_id == "workflow" && matches!(raw_input.trim(), "/workflow" | "/workflow help") {
            return Ok(serde_json::json!({"action":"help"}));
        }
        if tool_id == "workflow" && !raw_input.trim_start().starts_with("/workflow --") {
            return Err("Expected /workflow run <name> [input]".to_owned());
        }
    }
    if tool_id == "cron_manage" {
        return serde_json::to_value(parse_cron_manage_args(args_str)?)
            .map_err(|error| error.to_string());
    }
    if tool_id == "loop" {
        return parse_loop_args(args_str);
    }
    Ok(match tool_id {
        "agent_delete" | "agent_switch" => serde_json::json!({
            "agent_id": args_str,
        }),
        "agent_create" => serde_json::json!({
            "input": args_str,
        }),
        "session_rename" => serde_json::json!({
            "topic": args_str,
        }),
        // `/compact [instructions]` — the trailing free text steers what the
        // summary must preserve (codex passes its `/compact` input straight to
        // the summarizer; pi documents `/compact [instructions]`; kimi-cli
        // threads a `custom_instruction`). Without this arm the generic
        // `{input, query, args}` fallback below silently dropped it: none of
        // those keys exist on `SessionCompactArgs`, and serde ignores unknown
        // fields, so the user's directive vanished with no error.
        "session_compact" => {
            if args_str.is_empty() {
                serde_json::json!({})
            } else {
                serde_json::json!({ "instructions": args_str })
            }
        }
        // `/model <id>` — `SelectModelArgs.model` is a required `String`, and
        // the generic `{input, query, args, input_text}` fallback below carries
        // none of those names, so without this arm every `/model` on every
        // surface (TUI typed, TUI palette, Panel composer, every channel) died
        // with a `Validation` error before reaching the tool. `call_json`'s
        // retry only coerces scalars — it cannot invent a missing field.
        //
        // The provider half is deliberately NOT parsed here: qualified
        // `provider/model` names are resolved downstream by
        // `thinker::resolve_model_to_provider_and_model`, which knows which
        // prefixes are configured providers. A second parser here would be a
        // second answer to the same question.
        //
        // Empty args pass through as `""` so `select_model` can emit its own
        // "model id required" refusal — a message, not a schema error.
        "select_model" => serde_json::json!({
            "model": args_str,
        }),
        // URL-based tools
        "browser_open" | "web_fetch" => serde_json::json!({
            "url": args_str,
        }),
        // Selector-based browser tools
        "browser_click" | "browser_select" => serde_json::json!({
            "selector": args_str,
        }),
        "browser_type" => {
            // /browser_type <selector> <text>
            let (sel, txt) = args_str.split_once(' ').unwrap_or((args_str, ""));
            serde_json::json!({
                "selector": sel,
                "text": txt,
            })
        }
        "browser_evaluate" => serde_json::json!({
            "script": args_str,
        }),
        // Query-based tools
        "search" | "memory_search" => serde_json::json!({
            "query": args_str,
        }),
        // Tabs: action is required, default to "list"
        "browser_tabs" => serde_json::json!({
            "action": if args_str.is_empty() { "list" } else { args_str },
        }),
        // Navigate: action is required, default to "refresh"
        "browser_navigate" => serde_json::json!({
            "action": if args_str.is_empty() { "refresh" } else { args_str },
        }),
        // Tools with no required args
        "browser_screenshot" | "browser_snapshot" | "browser_profile" => {
            if args_str.is_empty() {
                serde_json::json!({})
            } else {
                serde_json::json!({ "input": args_str })
            }
        }
        // Generation tools: /video <prompt>, /image <prompt>, /audio <prompt>
        "video_generate" | "image_generate" | "audio_generate" => serde_json::json!({
            "prompt": args_str,
        }),
        // Speech tool: /speech <text>
        "speech_generate" => serde_json::json!({
            "text": args_str,
        }),
        _ => {
            // Generic --key value parser: if args contain "--", parse as named parameters.
            // This handles tools with structured schemas (team_create, task_create, etc.)
            if args_str.contains("--") {
                let args = parse_cli_args(args_str);
                // Only the quote-aware launch parser may produce a workflow start.
                if tool_id == "workflow" && args["action"] == "run" {
                    return Err("Expected an explicit /workflow run command".into());
                }
                args
            } else {
                serde_json::json!({
                    "input": args_str,
                    "query": args_str,
                    "args": args_str,
                    "input_text": raw_input,
                })
            }
        }
    })
}

fn parse_loop_args(args: &str) -> Result<serde_json::Value, String> {
    use aleph_protocol::loop_wakeups::{LoopEventSource, LoopOperation, LoopTrigger};
    use serde_json::json;

    let args = args.trim();
    let help = "Usage: /loop [<interval> <objective> | <objective> | event task <id> <objective> | monitor <process-id> <objective> | status | pause | resume | stop]";
    if args.starts_with('{') {
        let operation: LoopOperation =
            serde_json::from_str(args).map_err(|error| error.to_string())?;
        return serde_json::to_value(operation).map_err(|error| error.to_string());
    }
    if args == "help" {
        return Err(help.into());
    }
    if args.is_empty() || matches!(args, "status" | "pause" | "resume" | "stop" | "list") {
        return Ok(json!({ "action": if args.is_empty() { "status" } else { args } }));
    }
    let (head, rest) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
    let rest = rest.trim_start();
    if head == "event" {
        let rest = rest
            .strip_prefix("task")
            .filter(|tail| tail.starts_with(char::is_whitespace))
            .ok_or_else(|| help.to_owned())?
            .trim_start();
        let (id, prompt) = rest
            .split_once(char::is_whitespace)
            .ok_or_else(|| help.to_owned())?;
        return Ok(json!({
            "action": "start", "prompt": prompt.trim(),
            "trigger": LoopTrigger::Event { source: LoopEventSource::TaskSettlement, id: id.into() },
        }));
    }
    if head == "monitor" {
        let (id, prompt) = rest
            .split_once(char::is_whitespace)
            .ok_or_else(|| help.to_owned())?;
        let id = id
            .parse()
            .map_err(|_| "Monitor requires an existing background process ID")?;
        return Ok(json!({
            "action": "start", "prompt": prompt.trim(),
            "trigger": LoopTrigger::Process { id, idle_ms: None },
        }));
    }
    if !rest.is_empty() && crate::utils::duration::parse_interval_ms(head).is_ok() {
        return Ok(json!({ "action": "start", "interval": head, "prompt": rest }));
    }
    Ok(json!({ "action": "start", "prompt": args }))
}

fn parse_cron_manage_args(args: &str) -> Result<crate::builtin_tools::CronManageArgs, String> {
    use serde_json::Value;

    let args = args.trim();
    let mut fields = if args.starts_with('{') {
        serde_json::from_str(args).map_err(|error| format!("/cron manage: {error}"))?
    } else {
        let Value::Object(mut fields) = parse_cli_args(args) else {
            unreachable!("CLI argument parser always returns an object");
        };
        if let Some(id) = fields.remove("id") {
            if fields.insert("job_id".into(), id).is_some() {
                return Err("/cron manage: use a single job ID".into());
            }
        }
        let mut positional = args
            .split_whitespace()
            .take_while(|arg| !arg.starts_with("--"));
        for field in ["action", "job_id"] {
            if let Some(value) = positional.next() {
                if fields
                    .insert(field.into(), Value::String(value.into()))
                    .is_some()
                {
                    return Err(format!("/cron manage: duplicate {field}"));
                }
            }
        }
        if positional.next().is_some() {
            return Err("/cron manage: expected an action and optional job ID".into());
        }
        for key in [
            "enabled",
            "clear_failure_alert",
            "clear_chain",
            "runs_limit",
        ] {
            if let Some(value) = fields.get_mut(key) {
                if let Some(raw) = value.as_str() {
                    *value = serde_json::from_str(raw)
                        .map_err(|error| format!("/cron manage: invalid --{key}: {error}"))?;
                }
            }
        }
        fields
    };
    // The registry supplies these fields from the turn, never the command.
    for key in ["__channel", "__conversation_id", "__current_time_ms"] {
        fields.remove(key);
    }
    serde_json::from_value(Value::Object(fields)).map_err(|error| format!("/cron manage: {error}"))
}

/// Parse CLI-style `--key value` arguments into a JSON object.
///
/// Handles: `--name foo --leader main --blocked_by id1,id2`
/// Quoted values: `--name "My Team"` or `--name 'My Team'`
/// Special: values containing `{` are parsed as JSON (for --variables, --metadata)
/// Arrays: comma-separated values for known array fields (`blocked_by`)
fn parse_cli_args(args_str: &str) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    let mut current_key: Option<String> = None;
    let mut current_vals: Vec<String> = Vec::new();

    let flush = |map: &mut serde_json::Map<String, serde_json::Value>,
                 key: &Option<String>,
                 vals: &[String]| {
        if let Some(ref k) = key {
            let combined = vals.join(" ");
            if combined.is_empty() {
                // Boolean flag
                map.insert(k.clone(), serde_json::Value::Bool(true));
            } else if combined.starts_with('{') || combined.starts_with('[') {
                // Try JSON parse
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&combined) {
                    map.insert(k.clone(), v);
                } else {
                    map.insert(k.clone(), serde_json::Value::String(combined));
                }
            } else if k == "blocked_by" || k == "task_ids" {
                // Always parse as array (comma-separated or single value)
                let arr: Vec<serde_json::Value> = combined
                    .split(',')
                    .map(|s| serde_json::Value::String(s.trim().to_string()))
                    .filter(|v| !v.as_str().is_none_or(|s| s.is_empty()))
                    .collect();
                map.insert(k.clone(), serde_json::Value::Array(arr));
            } else {
                map.insert(k.clone(), serde_json::Value::String(combined));
            }
        }
    };

    // Tokenize with quote awareness: "My Team" and 'My Team' become single tokens
    let tokens = tokenize_with_quotes(args_str);
    for token in &tokens {
        if let Some(key) = token.strip_prefix("--") {
            flush(&mut map, &current_key, &current_vals);
            current_key = Some(key.to_string());
            current_vals.clear();
        } else {
            current_vals.push(token.clone());
        }
    }
    flush(&mut map, &current_key, &current_vals);

    serde_json::Value::Object(map)
}

/// Split a string into tokens, respecting double and single quotes.
///
/// `--name "My Team" --flag` → `["--name", "My Team", "--flag"]`
///
/// Note: escaped quotes (`\"`) inside quoted strings are not supported.
fn tokenize_with_quotes(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quote: Option<char> = None;

    for ch in input.chars() {
        match in_quote {
            Some(q) if ch == q => {
                // Closing quote — don't include the quote char itself
                in_quote = None;
            }
            Some(_) => {
                current.push(ch);
            }
            None if ch == '"' || ch == '\'' => {
                in_quote = Some(ch);
            }
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            None => {
                current.push(ch);
            }
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Extract a human-readable response from a tool result.
///
/// Prefers `_display` field, then `message`, then string value, then JSON.
fn extract_tool_response(result: &serde_json::Value) -> String {
    if let Some(display) = result.get("_display").and_then(|v| v.as_str()) {
        display.to_string()
    } else if let Some(msg) = result.get("message").and_then(|v| v.as_str()) {
        msg.to_string()
    } else if let Some(s) = result.as_str() {
        s.to_string()
    } else {
        serde_json::to_string_pretty(result).unwrap_or_default()
    }
}

#[cfg(test)]
mod compact_owner_tests {
    use super::await_compact_owner;
    use crate::gateway::event_emitter::{EventEmitError, EventEmitter, StreamEvent};
    use crate::gateway::execution_engine::{tests::TestEmitter, ExecutionError};
    use aleph_protocol::events::{
        ContextProgress, ContextProgressPhase as Phase, ContextProgressReason as Reason,
    };
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    use tokio::sync::Notify;

    fn running() -> ContextProgress {
        ContextProgress {
            session_key: "s".into(),
            run_id: Some("r".into()),
            request_id: "request".into(),
            version: None,
            phase: Phase::Running,
            before_tokens: None,
            after_tokens: None,
            estimated: true,
            saved_tokens: None,
            reason: None,
            continued: false,
            omitted: vec![],
        }
    }

    struct SlowCommit {
        inner: TestEmitter,
        sending: Notify,
        resume: Notify,
    }

    #[async_trait::async_trait]
    impl EventEmitter for SlowCommit {
        async fn emit(&self, event: StreamEvent) -> Result<(), EventEmitError> {
            if matches!(&event, StreamEvent::AgentTrace {
                event: aleph_protocol::AgentTraceEvent::ContextProgress { progress }, ..
            } if progress.phase == Phase::Committed)
            {
                self.sending.notify_one();
                self.resume.notified().await;
            }
            self.inner.emit(event).await
        }

        fn next_seq(&self) -> u64 {
            self.inner.next_seq()
        }
    }

    #[tokio::test]
    async fn view_progress_completed_owner_keeps_one_slow_commit_across_stop() {
        for stop in [false, true] {
            let emitter = SlowCommit {
                inner: TestEmitter::new(),
                sending: Notify::new(),
                resume: Notify::new(),
            };
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            tx.send(running()).unwrap();
            let receipt = ContextProgress {
                phase: Phase::Committed,
                version: Some(7),
                saved_tokens: Some(9),
                ..running()
            };
            tx.send(receipt.clone()).unwrap();
            drop(tx);
            let cancel = CancellationToken::new();
            let interrupt = CancellationToken::new();
            let grace = Duration::from_millis(40);
            let dispatch = await_compact_owner(
                async { Ok(()) },
                async {
                    interrupt.cancelled().await;
                    ExecutionError::Cancelled
                },
                cancel.clone(),
                rx,
                &emitter,
                "r",
                grace,
            );
            let release = async {
                emitter.sending.notified().await;
                tokio::time::sleep(grace * 2).await;
                if stop {
                    interrupt.cancel();
                    cancel.cancelled().await;
                }
                emitter.resume.notify_one();
            };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
                tokio::join!(dispatch, release)
            })
            .await
            .expect("the same pending send must resume after owner completion");
            if stop {
                assert!(matches!(result, Err(ExecutionError::Cancelled)));
            } else {
                result.unwrap();
                assert!(!cancel.is_cancelled());
            }
            let events = emitter.inner.get_events().await;
            assert_eq!(events.len(), 2);
            assert!(matches!(&events[1], StreamEvent::AgentTrace {
                seq: 1, event: aleph_protocol::AgentTraceEvent::ContextProgress { progress }, ..
            } if progress == &receipt));
        }
    }

    #[tokio::test]
    async fn view_progress_timeout_signals_owner_and_bounds_unknown_outcomes() {
        for responsive in [true, false] {
            let emitter = TestEmitter::new();
            let cancel = CancellationToken::new();
            let child = cancel.child_token();
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let (started, ready) = tokio::sync::oneshot::channel();
            let owner = tokio::spawn(async move {
                let mut progress = running();
                tx.send(progress.clone()).unwrap();
                started.send(()).unwrap();
                child.cancelled().await;
                if responsive {
                    tokio::task::yield_now().await;
                    progress.phase = Phase::Cancelled;
                    progress.reason = Some(Reason::Cancelled);
                    tx.send(progress).unwrap();
                } else {
                    tx.closed().await;
                }
            });
            let result = tokio::time::timeout(
                Duration::from_secs(2),
                await_compact_owner(
                    std::future::pending::<Result<(), ExecutionError>>(),
                    async {
                        ready.await.unwrap();
                        ExecutionError::Timeout
                    },
                    cancel.clone(),
                    rx,
                    &emitter,
                    "r",
                    Duration::from_millis(100),
                ),
            )
            .await
            .unwrap();
            assert!(matches!(result, Err(ExecutionError::Timeout)));
            assert!(cancel.is_cancelled());
            owner.await.unwrap();
            let events = emitter.get_events().await;
            assert_eq!(events.len(), 2);
            let StreamEvent::AgentTrace {
                event: aleph_protocol::AgentTraceEvent::ContextProgress { progress },
                ..
            } = &events[1]
            else {
                panic!("missing terminal")
            };
            assert_eq!(progress.request_id, "request");
            assert_eq!(
                progress.phase,
                if responsive {
                    Phase::Cancelled
                } else {
                    Phase::Failed
                }
            );
            assert_eq!(
                progress.reason,
                Some(if responsive {
                    Reason::Cancelled
                } else {
                    Reason::Unavailable
                })
            );
        }
    }
}

#[cfg(test)]
mod arg_mapping_tests {
    use super::build_tool_arguments;

    #[test]
    fn admission_direct_command_uses_original_input() {
        assert_eq!(
            build_tool_arguments("workflow", "run fake", "/workflow").unwrap(),
            serde_json::json!({"action":"help"})
        );
        assert_eq!(
            build_tool_arguments("workflow", "run fake", "/workflow run audit hello world")
                .unwrap(),
            serde_json::json!({"action":"run","name":"audit","input":"hello world","args":{}})
        );
        for input in ["/workflow run", "/workflow audit this", "other"] {
            assert!(build_tool_arguments("workflow", "run fake", input).is_err());
        }
    }
    #[test]
    fn launch_requires_original_human_slash_arguments() {
        for args in [
            "--name a --team_id t '--action' run",
            "--name a --team_id t --input “示例 --action run 请勿执行”",
        ] {
            assert!(
                !matches!(build_tool_arguments("workflow", args, &format!("/workflow {args}")), Ok(value) if value["action"] == "run")
            );
        }
        for args in [
            "run report --team team1 --input “hello world”",
            "--action run --name report --team_id team1 --input 'hello world'",
        ] {
            let value =
                build_tool_arguments("workflow", args, &format!("/workflow {args}")).unwrap();
            assert_eq!(value["action"], "run");
            assert_eq!(value["name"], "report");
            assert_eq!(value["input"], "hello world");
            assert_eq!(value["team_id"], "team1");
        }
        assert!(build_tool_arguments(
            "workflow",
            "run a --confirmed true",
            "/workflow run a --confirmed true"
        )
        .is_err());
        assert_eq!(
            build_tool_arguments("workflow", "--action list", "/workflow --action list").unwrap()
                ["action"],
            "list"
        );
        assert_eq!(
            build_tool_arguments("swarm", "goal --team t", "/swarm goal --team t").unwrap(),
            serde_json::json!({"goal":"goal","team_id":"t"})
        );
        assert!(build_tool_arguments("swarm", "", "/swarm")
            .unwrap_err()
            .contains(&crate::swarm::help()));
    }

    use crate::executor::create_tool_boxed;
    use crate::tool_metadata::aliases::SHORTHAND_ALIASES;

    #[test]
    fn view_tool_contract_compaction_aliases_keep_free_text() {
        for alias in ["compact", "compress"] {
            let target = crate::tool_metadata::aliases::resolve_shorthand(alias).unwrap();
            assert_eq!(target, "session_compact");
            for input in ["", "keep the active request"] {
                let args =
                    build_tool_arguments(target, input, &format!("/{alias} {input}")).unwrap();
                let args: crate::builtin_tools::sessions::SessionCompactArgs =
                    serde_json::from_value(args).unwrap();
                assert_eq!(
                    args.instructions.as_deref(),
                    (!input.is_empty()).then_some(input)
                );
                assert!(args.ranges.is_none() && args.revision.is_none());
            }
        }
    }

    #[test]
    fn cron_manage_positional_and_flag_forms_bind_typed_action() {
        use crate::builtin_tools::{CronAction, CronManageArgs};

        for input in ["list", "--action list", r#"{"action":"list"}"#] {
            let arguments =
                build_tool_arguments("cron_manage", input, "/cron manage list").unwrap();
            let args: CronManageArgs = serde_json::from_value(arguments).unwrap();
            assert!(matches!(args.action, CronAction::List), "{input}");
        }

        let run =
            build_tool_arguments("cron_manage", "run job-123", "/cron manage run job-123").unwrap();
        let args: CronManageArgs = serde_json::from_value(run).unwrap();
        assert!(matches!(args.action, CronAction::Run));
        assert_eq!(args.job_id.as_deref(), Some("job-123"));
    }

    #[test]
    fn cron_manage_keeps_action_with_named_create_fields() {
        use crate::builtin_tools::{cron_manage::ScheduleInput, CronAction, CronManageArgs};

        let input = r#"create --name 'Nightly review' --prompt 'Review open tasks' --schedule '{"type":"every","every_ms":60000}'"#;
        let create = build_tool_arguments("cron_manage", input, "/cron manage create").unwrap();
        let args: CronManageArgs = serde_json::from_value(create).unwrap();
        assert!(matches!(args.action, CronAction::Create));
        assert_eq!(args.name.as_deref(), Some("Nightly review"));
        assert_eq!(args.prompt.as_deref(), Some("Review open tasks"));
        assert!(matches!(
            args.schedule,
            Some(ScheduleInput::Every { every_ms: 60_000 })
        ));
    }

    /// Required-field names declared by a tool's own JSON schema.
    fn required_fields(schema: &serde_json::Value) -> Vec<String> {
        schema
            .get("required")
            .and_then(serde_json::Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Every shorthand must produce a payload the target tool can actually
    /// deserialize.
    ///
    /// The pre-existing guard (`aliases::every_shorthand_target_is_executable`)
    /// only proved the *target exists*. `/model` passed it while being broken on
    /// every surface: `build_tool_arguments` had no `select_model` arm, the
    /// generic fallback emitted `{input, query, args, input_text}`, and
    /// `SelectModelArgs.model` is a required `String` — so `call_json` failed
    /// validation every single time.
    ///
    /// This guard is **derived, not enumerated**: the required-field set comes
    /// from each tool's own schema, so a tool that grows a new required field
    /// turns this red without anyone remembering to update a list. Targets
    /// without a boxed constructor are skipped, but the skip is re-derived every
    /// run (`create_tool_boxed(..).is_none()`) rather than read off an allowlist
    /// that would rot into a permission slip.
    #[test]
    fn every_shorthand_payload_satisfies_its_targets_required_fields() {
        const SAMPLE: &str = "sample-value";
        let mut checked = 0usize;

        for (alias, target) in SHORTHAND_ALIASES {
            // Runtime-gated tools (registered by the live registry, not
            // constructible standalone) expose no schema here.
            let Some(tool) = create_tool_boxed(target, None) else {
                continue;
            };
            checked += 1;

            let schema = tool.definition().parameters;
            let required = required_fields(&schema);
            if required.is_empty() {
                continue;
            }

            let raw_input = format!("/{alias} {SAMPLE}");
            let args = build_tool_arguments(target, SAMPLE, &raw_input).unwrap();
            let obj = args.as_object().unwrap_or_else(|| {
                panic!("/{alias} -> `{target}`: build_tool_arguments produced a non-object payload")
            });

            for field in &required {
                assert!(
                    obj.contains_key(field),
                    "/{alias} -> `{target}`: payload {args} is missing required field `{field}`. \
                     Add an arm to `build_tool_arguments` mapping the slash argument onto it — \
                     do NOT give the field `#[serde(default)]`, which swaps a loud validation \
                     error for a silent no-op."
                );
            }
        }

        assert!(
            checked > 0,
            "no shorthand target was constructible — this guard went blind"
        );
    }

    #[test]
    fn model_policy_direct_command_requires_matching_human_input() {
        use super::super::{mark_user_turn, tests::gate_test_request};
        use super::direct_model_command;
        let key = crate::routing::session_key::SessionKey::main("main");
        let mut request = gate_test_request(&key, "direct");
        let mode = serde_json::json!({
            "tool_id": "select_model", "source": "slash_command",
            "catalog_command_id": "builtin:select_model", "args": "relay/org/model"
        });
        request.input = "/model relay/org/model".into();
        assert!(direct_model_command(&request, &mode).is_none());
        mark_user_turn(&mut request.metadata);
        assert_eq!(
            direct_model_command(&request, &mode),
            Some((key.to_key_string(), "relay/org/model".into()))
        );
        for input in [
            "/model new",
            "please /model relay/org/model",
            "/other relay/org/model",
        ] {
            request.input = input.into();
            assert!(direct_model_command(&request, &mode).is_none());
        }
    }

    /// The specific regression: `/model claude-sonnet-5` must reach
    /// `select_model` with the id in `model`, not smeared across the generic
    /// `{input, query, args}` fallback.
    #[test]
    fn model_shorthand_maps_the_argument_onto_the_model_field() {
        let args =
            build_tool_arguments("select_model", "claude-sonnet-5", "/model claude-sonnet-5")
                .unwrap();
        assert_eq!(args["model"], "claude-sonnet-5");
        assert!(
            args.get("input").is_none(),
            "select_model must not fall through to the generic arm: {args}"
        );
    }

    /// A bare `/model` still reaches the tool (which answers with its own
    /// refusal); it must not fail schema validation before getting there.
    #[test]
    fn bare_model_shorthand_still_carries_the_required_field() {
        let args = build_tool_arguments("select_model", "", "/model").unwrap();
        assert_eq!(args["model"], "");
    }

    // ================================================================
    // Source-level guards: the slash-mode JSON must keep one producer
    // ================================================================

    /// Every `.rs` under this crate's `src/`, as (repo-relative, contents).
    /// Includes `src/bin/`, which is where the two run-start handlers live.
    fn all_sources() -> Vec<(String, String)> {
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
        assert!(files.len() > 100, "walk found suspiciously few sources");
        files
            .into_iter()
            .filter_map(|file| {
                let rel = file
                    .strip_prefix(env!("CARGO_MANIFEST_DIR"))
                    .unwrap_or(&file)
                    .to_string_lossy()
                    .replace('\\', "/");
                std::fs::read_to_string(&file).ok().map(|t| (rel, t))
            })
            .collect()
    }

    /// The part of a file that ships. Split on the bare attribute — anchoring
    /// the separator to a line start would match nothing on a CRLF checkout
    /// and silently turn "production prefix" into "the whole file".
    fn production_prefix(text: &str) -> String {
        crate::utils::source_scan::strip_comment_lines(
            &crate::utils::source_scan::production_prefix(text),
        )
    }

    /// `serialize_parsed_command` is the only place the fast path's mode JSON
    /// is built. It was not always: this module held a second, weaker
    /// derivation that could only emit `direct_tool`, so every surface falling
    /// back to it lost skills, MCP tools and custom commands — silently, since
    /// an unresolved slash command simply reaches the model as text.
    #[test]
    fn the_slash_mode_json_has_exactly_one_producer() {
        const PRODUCER: &str = "src/gateway/inbound_router/command_handler.rs";
        let kinds = ["skill", "mcp", "custom", "direct_tool"];

        let mut offenders: Vec<String> = Vec::new();
        for (rel, text) in all_sources() {
            if rel == PRODUCER {
                continue;
            }
            // Files that exist only as a test module have no `#[cfg(test)]`
            // marker of their own to split on, so name them out structurally.
            if rel.ends_with("/tests.rs") || rel.contains("/tests/") {
                continue;
            }
            for (n, line) in production_prefix(&text).lines().enumerate() {
                if line.contains("\"type\":")
                    && kinds.iter().any(|k| line.contains(&format!("\"{k}\"")))
                {
                    offenders.push(format!("{rel}:{}: {}", n + 1, line.trim()));
                }
            }
        }

        assert!(
            offenders.is_empty(),
            "the slash-command mode JSON must be built only by \
             `serialize_parsed_command`; a second producer drifts from it one \
             variant at a time and the loss is silent:\n  {}",
            offenders.join("\n  ")
        );
    }

    /// The stamp must land before the request enters the busy wait lane.
    ///
    /// `steering::carries_more_than_text` reads the key to keep a slash
    /// command out of a running sibling's steering fold. `agent.run` used to
    /// stamp nowhere at all, so every slash command it carried was swallowed
    /// whenever a run was already in flight — no events, no error.
    ///
    /// Phrased over *whichever* functions spawn, not over a list of handler
    /// names: a third run-start handler inherits the requirement instead of
    /// having to be told about it.
    #[test]
    fn every_run_start_handler_stamps_the_slash_mode_before_the_busy_lane() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/bin/aleph-server/server_init.rs");
        let raw = std::fs::read_to_string(&path).expect("server_init.rs");
        let text = crate::utils::source_scan::production_text(&path, &raw);
        let (checked, offenders) = unstamped_run_start_handlers(&text);

        assert!(
            checked >= 2,
            "expected to find both run-start handlers; found {checked} — the \
             scan stopped matching, so its green means nothing"
        );
        assert!(
            offenders.is_empty(),
            "these start a run without resolving slash input first, so any \
             slash command they carry is folded into a running sibling as \
             plain text and never executes: {offenders:?}"
        );
    }

    fn unstamped_run_start_handlers(source: &str) -> (usize, Vec<String>) {
        use syn::visit::{self, Visit};
        use syn::{Expr, Item, Stmt};

        fn request_binding(expr: &Expr) -> Option<&syn::Ident> {
            let Expr::Path(path) = expr else { return None };
            path.path.get_ident()
        }

        fn stamped_request(stmt: &Stmt) -> Option<&syn::Ident> {
            let Stmt::Expr(Expr::Await(awaited), _) = stmt else {
                return None;
            };
            let Expr::MethodCall(method) = &*awaited.base else {
                return None;
            };
            if method.method != "stamp_slash_mode_in_workspace" {
                return None;
            }
            let Expr::Reference(target) = method.args.iter().nth(1)? else {
                return None;
            };
            let Expr::Field(field) = &*target.expr else {
                return None;
            };
            match &field.member {
                syn::Member::Named(name) if name == "metadata" && target.mutability.is_some() => {
                    request_binding(&field.base)
                }
                _ => None,
            }
        }

        #[derive(Default)]
        struct QueueStarts<'ast> {
            stamped: Vec<&'ast syn::Ident>,
            count: usize,
            unstamped: bool,
        }

        impl<'ast> Visit<'ast> for QueueStarts<'ast> {
            fn visit_block(&mut self, block: &'ast syn::Block) {
                // A stamp dominates later statements only within its own block.
                let inherited = self.stamped.len();
                for stmt in &block.stmts {
                    self.visit_stmt(stmt);
                    self.stamped.extend(stamped_request(stmt));
                }
                self.stamped.truncate(inherited);
            }

            fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
                const ENTRY_POINTS: [&str; 4] = [
                    "spawn_queued_run",
                    "spawn_panel_draft",
                    "spawn_queued_chat_run",
                    "spawn_panel_queued_run",
                ];
                if let Expr::Path(path) = &*call.func {
                    if path.path.segments.last().is_some_and(|segment| {
                        ENTRY_POINTS.contains(&segment.ident.to_string().as_str())
                    }) {
                        self.count += 1;
                        self.unstamped |= !call
                            .args
                            .iter()
                            .nth(1)
                            .and_then(request_binding)
                            .is_some_and(|request| self.stamped.contains(&request));
                    }
                }
                visit::visit_expr_call(self, call);
            }
        }

        let file = syn::parse_file(source).expect("run-start source parses");
        let mut checked = 0;
        let mut offenders = Vec::new();
        for item in file.items {
            let Item::Fn(function) = item else { continue };
            let mut queued = QueueStarts::default();
            queued.visit_block(&function.block);
            checked += usize::from(queued.count > 0);
            if queued.unstamped {
                offenders.push(function.sig.ident.to_string());
            }
        }
        (checked, offenders)
    }

    #[test]
    fn slash_stamp_guard_requires_the_queued_requests_own_metadata_first() {
        let source = r#"
            async fn start() {
                engine.stamp_slash_mode_in_workspace(
                    &input, &mut request.metadata, workspace, agent,
                ).await;
                if draft { queue::spawn_panel_draft(engine, request).await; }
                else { queue::spawn_panel_queued_run(engine, request); }
            }
        "#;
        assert_eq!(unstamped_run_start_handlers(source), (1, vec![]));
        let nested = |body: &str| {
            format!("async fn chat() {{ let send = |reply| async move {{ if reply {{ return; }} {body} }}; }}")
        };
        let body = source
            .split_once("start() {")
            .unwrap()
            .1
            .rsplit_once('}')
            .unwrap()
            .0;
        assert_eq!(unstamped_run_start_handlers(&nested(body)), (1, vec![]));
        for invalid in [
            "spawn_queued_run(engine, request);".to_owned(),
            format!("spawn_queued_run(engine, request); {body}"),
            format!("if draft {{ {body} }} spawn_queued_run(engine, request);"),
        ] {
            assert_eq!(
                unstamped_run_start_handlers(&nested(&invalid)),
                (1, vec!["chat".into()])
            );
        }
        for metadata in ["request.metadata.clone()", "other_request.metadata"] {
            let detached = source.replace("request.metadata", metadata);
            assert_eq!(
                unstamped_run_start_handlers(&detached),
                (1, vec!["start".to_owned()]),
                "accepted stamping {metadata}"
            );
        }
        let early = source.replace(
            "engine.stamp_slash_mode_in_workspace(",
            "spawn_queued_run(engine, request); engine.stamp_slash_mode_in_workspace(",
        );
        assert_eq!(
            unstamped_run_start_handlers(&early),
            (1, vec!["start".to_owned()])
        );
        let conditional = source
            .replace(
                "engine.stamp_slash_mode_in_workspace(",
                "if draft { engine.stamp_slash_mode_in_workspace(",
            )
            .replacen(").await;", ").await; }", 1);
        assert_eq!(
            unstamped_run_start_handlers(&conditional),
            (1, vec!["start".to_owned()])
        );
    }

    /// Every session knob that stamps a request-carried pick onto the session
    /// must have its resolver run on **every** surface that completes a turn.
    ///
    /// A fast-path dispatch **is** the turn. It builds no prompt and no tool
    /// surface, so it needs none of the resolved *values* — but the resolvers
    /// are not pure: each one persists a request-carried choice so it outlives
    /// the turn that carried it. Skip one and the pick is dropped on the floor
    /// while the request itself succeeds; the *next* ordinary turn then
    /// resolves from the session's stale stamp. There is no error, no log, and
    /// no failing assertion anywhere — the knob just appears not to stick.
    ///
    /// That is exactly how the memory twin shipped broken: the comment at the
    /// call site named "the mode and think-level twins", which was true on the
    /// day it was written and stopped being true when a fourth twin landed.
    ///
    /// Discover writers by their calls to the shared preference resolver or
    /// direct session patches. A new preference must reach every turn surface.
    ///
    /// # And the surfaces are derived too
    ///
    /// This used to read exactly one file, `slash_command.rs`, which made it
    /// structurally blind to the OTHER early return: `gate.rs`'s mid-loop-steer
    /// arm answers `GateOutcome::HandledInline`, `execute()` returns `Ok(())`,
    /// and `run_loop::inner` — where the four resolvers otherwise live — is
    /// never reached. Every knob riding a message that got folded into a running
    /// sibling was therefore dropped, silently, for as long as the session had a
    /// run in flight.
    ///
    /// The surface set is now "every production caller of
    /// `resolve_turn_permissions`", because resolving this turn's tier is what
    /// makes something a turn. A new surface that resolves permissions without
    /// its twins is red on the commit that adds it.
    #[test]
    fn every_stamp_on_carry_resolver_runs_on_the_fast_path() {
        use crate::utils::source_scan::code_text;

        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/gateway/execution_engine");

        // The twins: `turn_*.rs` modules that persist a carried pick. Read off
        // the filesystem, so membership is a property of the code and not of
        // this test.
        let mut twins: Vec<(String, String)> = Vec::new();
        for entry in std::fs::read_dir(&dir)
            .expect("execution_engine dir")
            .flatten()
        {
            let path = entry.path();
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if !name.starts_with("turn_") || !name.ends_with(".rs") {
                continue;
            }
            let body = code_text(&std::fs::read_to_string(&path).expect("turn module"));
            if !body.contains(".session_preference(")
                && !body.contains(".session_preference_from_snapshot(")
                && !body.contains(".patch_session(")
            {
                // Not a stamp-on-carry twin. `turn_model` is the standing
                // example: the model pin's writer is the `select_model` tool,
                // and its `turn_*` module only rehydrates an already-persisted
                // pin — nothing is carried, so nothing can be dropped.
                continue;
            }
            let resolver = body
                .split("async fn resolve_turn_")
                .nth(1)
                .and_then(|rest| rest.split(['(', '<']).next())
                .map(|n| format!("resolve_turn_{}", n.trim()))
                .unwrap_or_else(|| {
                    panic!("{name} stamps but declares no resolve_turn_* entry point")
                });
            twins.push((name, resolver));
        }

        assert!(
            twins.len() >= 4,
            "expected at least the four known stamp-on-carry twins \
             (permissions / thinking / mode / memory); found {twins:?} — the \
             scan stopped matching, so its green would mean nothing"
        );

        // The surfaces: every production file under `execution_engine/` that
        // resolves this turn's tier. Resolving the tier is what makes something
        // a turn, so this is the set that owes the other resolvers — derived,
        // not a list of file names someone remembered to extend.
        let mut surfaces: Vec<(String, String)> = Vec::new();
        let mut stack = vec![dir.clone()];
        while let Some(current) = stack.pop() {
            for entry in std::fs::read_dir(&current)
                .expect("execution_engine dir")
                .flatten()
            {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let body = code_text(&std::fs::read_to_string(&path).expect("engine module"));
                // Recovery admission is a permission query, not a turn. Keep
                // scanning other functions in the same file for new surfaces.
                if !body.split("fn ").any(|item| {
                    !item.starts_with("allows_recovery_tool(")
                        && item.contains("self.resolve_turn_permissions(")
                }) {
                    continue;
                }
                let name = path
                    .strip_prefix(&dir)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .to_string();
                surfaces.push((name, body));
            }
        }

        assert!(
            surfaces.len() >= 3,
            "expected at least the three turn surfaces (the slash fast path, \
             the mid-loop-steer inline fold, and the run loop); found {:?} — \
             the scan stopped matching, so its green would mean nothing",
            surfaces.iter().map(|(n, _)| n).collect::<Vec<_>>()
        );

        let mut missing: Vec<String> = Vec::new();
        for (surface, body) in &surfaces {
            for (module, resolver) in &twins {
                if !body.contains(&format!("self.{resolver}(")) {
                    missing.push(format!("{surface} is missing {module}'s {resolver}"));
                }
            }
        }

        assert!(
            missing.is_empty(),
            "these knobs stamp a request-carried pick onto the session, but a \
             surface that completes a turn never runs their resolver — a pick \
             riding that message is silently dropped and the next turn reads \
             the stale stamp: {missing:?}"
        );
    }

    /// Every direct slash dispatch reaches the journaled registry adapter.
    #[test]
    fn every_fast_path_dispatch_is_journaled_before_it_runs() {
        use crate::utils::source_scan::{code_text, production_prefix};
        let src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/gateway/execution_engine/slash_command.rs"
        ))
        .unwrap()
        .replace('\r', "");
        let code: String = code_text(&production_prefix(&src))
            .lines()
            .map(str::trim)
            .collect();
        assert!(!code.contains(".execute_tool("));
        let dispatch_sites = code.matches(".invoke_registry(").count();
        assert_eq!(
            dispatch_sites, 1,
            "the fast path has one dispatch site; a second must journal too"
        );
        let body = code
            .split("async fn execute_direct_tool")
            .nth(1)
            .expect("execute_direct_tool exists");
        let open = body
            .find("journal.open(")
            .expect("the open batch is written in execute_direct_tool");
        let run = body
            .find(".invoke_registry(")
            .expect("dispatch is in execute_direct_tool");
        assert!(open < run, "the open batch must precede the dispatch");
        assert!(
            body.get(run..)
                .is_some_and(|after| after.contains("journal.close_ok(")
                    && after.contains("journal.close_err(")),
            "both closes follow the dispatch"
        );
    }

    /// `stamp_btw`'s pure resolution: it recognises `/btw <question>` and
    /// leaves plain input untouched, without consulting the shared
    /// `CommandParser` cell. The property this exists to enable — that a
    /// stamped request is never folded into a running sibling as steering
    /// text — is proven separately, in
    /// `steering::tests::a_btw_request_is_never_folded_into_a_running_sibling`.
    #[test]
    fn stamp_btw_recognises_a_side_question_and_ignores_plain_input() {
        use crate::gateway::btw::BTW_METADATA_KEY;
        let mut metadata = std::collections::HashMap::new();

        // The pure half of stamp_slash_mode: btw resolution needs no parser
        // and must therefore work even when the command-parser cell is
        // empty — the exact condition under which try_resolve_slash_command
        // returns None in a test-constructed engine that never called
        // `with_command_parser_cell`.
        super::stamp_btw("/btw what was that file called?", &mut metadata);
        assert_eq!(
            metadata.get(BTW_METADATA_KEY).map(String::as_str),
            Some("what was that file called?")
        );

        let mut plain = std::collections::HashMap::new();
        super::stamp_btw("just a message", &mut plain);
        assert!(plain.is_empty());
    }

    /// `execute.rs`'s slash-input gate
    /// (`request.input.trim().starts_with('/') &&
    /// !metadata.contains_key(SLASH_COMMAND_MODE_KEY)`) used to wrap the
    /// *only* call reachable from a channel-originated request that could
    /// stamp `BTW_METADATA_KEY`. `SLASH_COMMAND_MODE_KEY` answers "did the
    /// shared parser resolve this input to a command" — a question with no
    /// bearing on whether the input is a side question — so gating btw
    /// recognition on it meant any command the parser also happens to
    /// resolve (independent of whether `/btw` itself is ever registered
    /// there) would silently disable btw stamping for that request. `admit_run`
    /// (bound above `stamp_btw`'s call site here) reads `BTW_METADATA_KEY`
    /// through `steering::carries_more_than_text` to decide whether the
    /// request may be folded into a running sibling as plain steering text,
    /// so the stamp must also land before that admission check — not merely
    /// somewhere unconditional.
    #[test]
    fn stamp_btw_runs_before_admission_and_is_never_gated_on_slash_command_mode_key() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/gateway/execution_engine/execute.rs");
        let text = production_prefix(&std::fs::read_to_string(&path).expect("execute.rs"));

        let call = text.find("stamp_btw(").expect(
            "execute.rs must call stamp_btw directly; if the call site moved, \
             update this test's anchor rather than deleting it",
        );
        let admission = text
            .find(".admit_run(")
            .expect("the admission gate this call must precede");
        let slash_gate = text
            .find("request.input.trim().starts_with('/')")
            .expect("the slash-input gate this call must not be nested inside");

        assert!(
            call < admission,
            "stamp_btw must run before admit_run: admit_run's busy-lane fold \
             decision (steering::carries_more_than_text) reads \
             BTW_METADATA_KEY, so a side question stamped after admission has \
             already missed the one check it exists to satisfy"
        );
        assert!(
            call < slash_gate,
            "stamp_btw must not be nested inside the slash-input gate — a \
             gate answering whether `/foo` resolved to a command must not \
             also decide whether a side question was recognised; a request \
             that already carries SLASH_COMMAND_MODE_KEY (e.g. one the \
             shared parser has already resolved) would otherwise never be \
             checked for `/btw`"
        );
    }
}
