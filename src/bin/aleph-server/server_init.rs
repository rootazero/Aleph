//! Server initialization helpers for Aleph Gateway
//!
//! This module contains helper functions for agent runs.

use alephcore::sync_primitives::Arc;

use alephcore::gateway::busy_queue::{
    spawn_panel_draft, spawn_panel_queued_run, spawn_queued_chat_run, spawn_queued_run,
    PanelShellOwners, PANEL_ATTACHMENT_LIMIT,
};
use alephcore::gateway::event_bus::GatewayEventBus;
use alephcore::gateway::handlers::agent::AgentRunManager;
use alephcore::gateway::router::AgentRouter;
use alephcore::gateway::{AgentRegistry, ExecutionEngine, GatewayEventEmitter};

/// Map a `BuildRunError` onto the wire.
///
/// One function, both real-engine handlers: a project denial must produce the
/// SAME `RESOURCE_NOT_FOUND` shape `projects.get` produces for an id that was
/// never minted, on `agent.run` and `chat.send` alike. Two hand-written
/// mappings would drift, and the direction they drift in — one of them saying
/// `INVALID_PARAMS: not a member` — is a cross-user existence oracle.
fn build_run_error_response(
    id: Option<serde_json::Value>,
    err: alephcore::gateway::handlers::agent::BuildRunError,
) -> alephcore::gateway::JsonRpcResponse {
    use alephcore::gateway::handlers::agent::BuildRunError;
    use alephcore::gateway::protocol::{INVALID_PARAMS, RESOURCE_NOT_FOUND};
    match err {
        BuildRunError::Invalid(msg) => {
            alephcore::gateway::JsonRpcResponse::error(id, INVALID_PARAMS, msg)
        }
        ref e @ BuildRunError::InvalidModel(_) => {
            alephcore::gateway::JsonRpcResponse::error(id, INVALID_PARAMS, e.to_string())
        }
        BuildRunError::ProjectNotFound(pid) => alephcore::gateway::JsonRpcResponse::error(
            id,
            RESOURCE_NOT_FOUND,
            format!("project not found: {pid}"),
        ),
        // Honest `PERMISSION_DENIED`, not the `not_found` its sibling uses —
        // see `BuildRunError::AgentForbidden`'s own doc for why an existence
        // oracle is not in play here. The text comes from `Display` so the
        // wording has one source across the RPC face and the string-typed
        // Simulated path.
        ref e @ BuildRunError::AgentForbidden(_) => alephcore::gateway::JsonRpcResponse::error(
            id,
            alephcore::gateway::protocol::PERMISSION_DENIED,
            e.to_string(),
        ),
    }
}

fn session_preparation_error_response(
    id: Option<serde_json::Value>,
) -> alephcore::gateway::JsonRpcResponse {
    alephcore::gateway::JsonRpcResponse::error(
        id,
        alephcore::gateway::protocol::INTERNAL_ERROR,
        "Session unavailable",
    )
}

/// Handle agent.run with real `ExecutionEngine`
///
/// `agent.run` is `chat.send` with a different param spelling — same router,
/// same engine, same wait lane — so it carries the SAME P1 visibility
/// obligation as its twin below (`handle_chat_send_with_engine`), and for the
/// same reason: it accepts a caller-supplied `session_key`, routes it through
/// `AgentRouter`, and starts a real run against it. Without the check a
/// member could write a turn into any other user's session and read the whole
/// transcript back out of the model, bypassing every `KeyChecked` guard the
/// `sessions.*`/`chat.*` family installs. Hence the `session_manager`
/// parameter, which this function needs for nothing else.
#[allow(clippy::too_many_arguments)]
pub async fn handle_run_with_engine<P, R>(
    request: alephcore::gateway::JsonRpcRequest,
    engine: Arc<ExecutionEngine<P, R>>,
    event_bus: Arc<GatewayEventBus>,
    router: Arc<AgentRouter>,
    agent_registry: Arc<AgentRegistry>,
    app_config: Arc<tokio::sync::RwLock<alephcore::Config>>,
    _workspace_manager: Option<Arc<alephcore::gateway::AgentEnvStore>>,
    session_manager: Arc<dyn alephcore::gateway::session_store::SessionStore>,
    telecom_lifecycle: Option<
        Arc<alephcore::gateway::telecom::lifecycle_tools::TelecomLifecycleService>,
    >,
) -> alephcore::gateway::JsonRpcResponse
where
    P: alephcore::thinker::ProviderRegistry + 'static,
    R: alephcore::executor::ToolRegistry + 'static,
{
    use alephcore::gateway::handlers::agent::AgentRunParams;
    use alephcore::gateway::protocol::{INTERNAL_ERROR, INVALID_PARAMS};
    use serde::Serialize;
    use serde_json::{json, Value};

    /// Result of agent.run request
    #[derive(Debug, Clone, Serialize)]
    struct AgentRunResult {
        pub run_id: String,
        pub session_key: String,
        pub accepted_at: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub message_id: Option<String>,
    }

    let retry = match alephcore::gateway::handlers::chat::retry_message_id(request.params.as_ref())
    {
        Ok(retry) => retry,
        Err(error) => {
            return alephcore::gateway::JsonRpcResponse::error(request.id, INVALID_PARAMS, error)
        }
    };
    // Parse params
    let params: AgentRunParams = match request.params {
        Some(Value::Object(map)) => match serde_json::from_value(Value::Object(map)) {
            Ok(p) => p,
            Err(e) => {
                return alephcore::gateway::JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    format!("Invalid params: {e}"),
                );
            }
        },
        _ => {
            return alephcore::gateway::JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "Missing or invalid params object",
            );
        }
    };

    // Validate input
    if params.input.trim().is_empty() {
        return alephcore::gateway::JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Input cannot be empty",
        );
    }

    // Generate run ID
    let run_id = uuid::Uuid::new_v4().to_string();

    // Resolve session key
    let session_key = router
        .route(
            params.session_key.as_deref(),
            params.channel.as_deref(),
            params.peer_id.as_deref(),
            // `AgentRunParams::agent_id` documents itself as "explicit target
            // agent ID (bypasses channel binding resolution)", and both of its
            // other consumers honor it — the `chat.send` twin forty lines down
            // and the Simulated-fallback `AgentRunManager::start_run`. This arm
            // passed `None` since the 2026-04 tree move, so `agent.run` was the
            // one face where naming an agent was accepted and silently dropped:
            // callers got the channel-bound or default agent and no error to
            // say so. Honoring it here is safe because the agent axis is now
            // authorized (`build_run_request`'s `caller_may_act_as_agent`) —
            // before that guard existed, connecting this wire would have been
            // widening an unchecked one.
            params.agent_id.as_deref(),
        )
        .await;

    let session_key_str = session_key.to_key_string();

    // P1 visibility chokepoint — identical placement and semantics to the
    // `chat.send` twin below (immediately after `router.route`, before any
    // agent resolution or run start): a caller-supplied `session_key` that
    // already belongs to someone else is refused; a brand-new key is NOT a
    // denial (the run that follows creates and stamps it). See
    // `visibility::existing_session_is_visible`.
    if !alephcore::gateway::visibility::existing_session_is_visible(
        session_manager.as_ref(),
        &session_key,
    )
    .await
    {
        return alephcore::gateway::visibility::not_found_response(request.id);
    }

    let accepted_at = chrono::Utc::now().to_rfc3339();

    // Resolve agent from session_key (which encodes the correct agent_id)
    let resolved_agent_id = session_key.agent_id().to_string();

    let agent = {
        let agent_opt = agent_registry.get(&resolved_agent_id).await;
        match agent_opt.or(agent_registry.get_default().await) {
            Some(a) => a,
            None => {
                return alephcore::gateway::JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    "No default agent available",
                );
            }
        }
    };

    // Create emitter for streaming events, respecting output_mode config
    let (output_mode, locale, busy_cfg) = {
        let cfg = app_config.read().await;
        let behavior = cfg.behavior.as_ref();
        let mode_str = behavior.map_or("typewriter", |b| b.output_mode.as_str());
        (
            alephcore::gateway::OutputMode::from_config(mode_str),
            alephcore::gateway::i18n::Locale::from_config(cfg.general.language.as_deref()),
            alephcore::gateway::busy_queue::BusyQueueConfig::from_execution(&cfg.execution),
        )
    };
    let emitter = Arc::new(GatewayEventEmitter::with_output_mode(
        event_bus.clone(),
        output_mode,
    ));

    // The RunRequest (metadata, project_root gate, attachments, model
    // override, voice pin) is built by the one shared builder both this real
    // engine path and the Simulated-fallback `AgentRunManager::start_run`
    // call — see `gateway::handlers::agent::build_run_request`.
    let slash_input = params.input.clone();
    let mut run_request =
        match alephcore::gateway::handlers::agent::build_run_request_with_services(
            run_id.clone(),
            &session_key,
            params,
            Some(&app_config),
            Some(&session_manager),
            agent.config(),
            telecom_lifecycle.as_ref(),
            Some(&event_bus),
        )
        .await
        {
            Ok(r) => r,
            Err(e) => return build_run_error_response(request.id, e),
        };

    // Publish the addressed session before acknowledging success. The request
    // scope is derived from the same metadata used by the queued engine, so
    // the returned incumbent is the canonical ownership record rather than a
    // second readiness flag.
    let metadata =
        match alephcore::gateway::execution_engine::prepare_session_for_run(&agent, &run_request)
            .await
        {
            Ok(metadata) if alephcore::gateway::visibility::session_visible(&metadata) => metadata,
            Ok(_) => return alephcore::gateway::visibility::not_found_response(request.id),
            Err(_) => return session_preparation_error_response(request.id),
        };
    let _ = metadata;
    let slash_workspace = run_request
        .workspace_path()
        .map(std::path::Path::to_path_buf);
    engine
        .stamp_slash_mode_in_workspace(
            &slash_input,
            &mut run_request.metadata,
            slash_workspace.as_deref(),
            agent.id(),
        )
        .await;

    let accepted = match alephcore::gateway::handlers::agent::accept_message(
        &run_request,
        &metadata,
        retry.as_deref(),
    ) {
        Ok(message) => message,
        Err(error) => {
            return alephcore::gateway::JsonRpcResponse::error(request.id, INVALID_PARAMS, error)
        }
    };
    let message_id = accepted.message_id();
    accepted
        .scope(async {
            // Spawn onto the shared per-session busy wait lane (same queue the inbound
            // router uses for channel messages).
            spawn_queued_run(
                engine.clone(),
                run_request,
                agent,
                emitter,
                busy_cfg,
                locale,
                "Agent run",
            );
        })
        .await;

    // Return immediate response
    let result = AgentRunResult {
        message_id,
        run_id,
        session_key: session_key_str,
        accepted_at,
    };

    alephcore::gateway::JsonRpcResponse::success(request.id, json!(result))
}

/// Handle chat.send with real `ExecutionEngine`
///
/// Same as `handle_run_with_engine` but accepts `chat.send` param format
/// (message instead of input) and returns chat-friendly response.
#[allow(clippy::too_many_arguments)]
pub async fn handle_chat_send_with_engine<P, R>(
    request: alephcore::gateway::JsonRpcRequest,
    shell_owners: Option<PanelShellOwners>,
    engine: Arc<ExecutionEngine<P, R>>,
    event_bus: Arc<GatewayEventBus>,
    router: Arc<AgentRouter>,
    agent_registry: Arc<AgentRegistry>,
    app_config: Arc<tokio::sync::RwLock<alephcore::Config>>,
    _workspace_manager: Option<Arc<alephcore::gateway::AgentEnvStore>>,
    _provider_registry: Arc<P>,
    session_manager: Arc<dyn alephcore::gateway::session_store::SessionStore>,
    telecom_lifecycle: Option<
        Arc<alephcore::gateway::telecom::lifecycle_tools::TelecomLifecycleService>,
    >,
    run_manager: Arc<AgentRunManager>,
    questions: (
        Option<Arc<dyn alephcore::teams::TeamStore>>,
        Arc<dyn alephcore::tasks::coordination::CoordTaskStore>,
    ),
) -> alephcore::gateway::JsonRpcResponse
where
    P: alephcore::thinker::ProviderRegistry + 'static,
    R: alephcore::executor::ToolRegistry + 'static,
{
    use alephcore::gateway::handlers::agent::AgentRunParams;
    use alephcore::gateway::handlers::chat::{chat_queue_controls_available, ChatSendParams};
    use alephcore::gateway::protocol::{INTERNAL_ERROR, INVALID_PARAMS};
    use serde::Serialize;
    use serde_json::{json, Value};

    #[derive(Debug, Clone, Serialize)]
    struct ChatSendResult {
        pub run_id: String,
        pub session_key: String,
        pub streaming: bool,
        pub queue_controls: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub message_id: Option<String>,
    }

    let catalog = request
        .params
        .as_ref()
        .filter(|p| p.get("catalog_submission").is_some())
        .map(|_| request.clone());
    if let Some(submission) = &catalog {
        if let Err(response) = alephcore::gateway::handlers::chat::admit_catalog_submission(
            submission,
            Some(session_manager.clone()),
        )
        .await
        {
            return response;
        }
    }
    let retry = match alephcore::gateway::handlers::chat::retry_message_id(request.params.as_ref())
    {
        Ok(retry) => retry,
        Err(error) => {
            return alephcore::gateway::JsonRpcResponse::error(request.id, INVALID_PARAMS, error)
        }
    };
    let reply = request.params.as_ref().unwrap_or(&Value::Null);
    let decoded: ChatSendParams = match reply {
        Value::Object(_) => match serde::Deserialize::deserialize(reply) {
            Ok(p) => p,
            Err(e) => {
                return alephcore::gateway::JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    format!("Invalid params: {e}"),
                );
            }
        },
        _ => {
            return alephcore::gateway::JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "Missing or invalid params object",
            );
        }
    };

    if let Err(error) = decoded.validate_queue_params() {
        return alephcore::gateway::JsonRpcResponse::error(request.id, INVALID_PARAMS, error);
    }
    let ChatSendParams {
        agent: params,
        run_only,
        queue_mode,
        interrupt_run_id,
    } = decoded;
    let queue_controls = chat_queue_controls_available();
    if queue_mode.is_some() && !queue_controls {
        return alephcore::gateway::JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Chat queue controls require an authenticated Panel account.",
        );
    }
    let attachment_count = params.attachments.len();
    if queue_mode.is_some() && attachment_count > PANEL_ATTACHMENT_LIMIT {
        return alephcore::gateway::JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "The draft exceeds the limit of 10 attachments and 512 KiB per message.",
        );
    }

    // Generate run ID
    let run_id = uuid::Uuid::new_v4().to_string();

    // Resolve session key (with explicit agent_id from Panel if provided)
    let session_key = router
        .route(
            params.session_key.as_deref(),
            params.channel.as_deref(),
            None,
            params.agent_id.as_deref(),
        )
        .await;

    let session_key_str = session_key.to_key_string();

    // P1 visibility chokepoint: a caller-supplied session_key that already
    // belongs to someone else must be refused before a run ever starts — a
    // brand-new key (nothing created yet) is NOT a denial, it is the
    // ordinary "first message of a new conversation" case and proceeds so
    // the run can create+stamp it. See `visibility::existing_session_is_visible`.
    if !alephcore::gateway::visibility::existing_session_is_visible(
        session_manager.as_ref(),
        &session_key,
    )
    .await
    {
        return alephcore::gateway::visibility::not_found_response(request.id);
    }

    let route_store = session_manager.clone();
    let route_session = session_key_str.clone();
    let rpc_id = request.id.clone();
    let send = |replay_answer| async move {
        if let (Some(teams), None, 0) = (
            questions.0.as_deref(),
            queue_mode.as_ref(),
            attachment_count,
        ) {
            match alephcore::gateway::handlers::coordination::workflow_answer(
                replay_answer,
                reply,
                &params.input,
                &session_key_str,
                None,
                teams,
                questions.1.as_ref(),
                session_manager.as_ref(),
            )
            .await
            {
                Ok(Some(answer)) => {
                    return alephcore::gateway::JsonRpcResponse::success(
                        request.id,
                        json!({
                            "session_key": session_key_str, "run_id": answer["run_id"], "streaming": false,
                            "queue_controls": queue_controls, "workflow_answer": answer,
                        }),
                    )
                }
                Ok(None) => (),
                Err(error) => {
                    return alephcore::gateway::JsonRpcResponse::error(
                        request.id,
                        INVALID_PARAMS,
                        error.to_string(),
                    )
                }
            }
        } else if replay_answer || reply.get("reply_to_task_id").is_some() {
            return alephcore::gateway::JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "Workflow answer unavailable",
            );
        }

        // Resolve agent from session_key (which now encodes the correct agent_id)
        let resolved_agent_id = session_key.agent_id().to_string();

        let agent = {
            let agent_opt = agent_registry.get(&resolved_agent_id).await;
            match agent_opt.or(agent_registry.get_default().await) {
                Some(a) => a,
                None => {
                    return alephcore::gateway::JsonRpcResponse::error(
                        request.id,
                        INTERNAL_ERROR,
                        "No default agent available",
                    );
                }
            }
        };

        // Create emitter for streaming events, respecting output_mode config
        let (output_mode, locale, busy_cfg) = {
            let cfg = app_config.read().await;
            let behavior = cfg.behavior.as_ref();
            let mode_str = behavior.map_or("typewriter", |b| b.output_mode.as_str());
            (
                alephcore::gateway::OutputMode::from_config(mode_str),
                alephcore::gateway::i18n::Locale::from_config(cfg.general.language.as_deref()),
                alephcore::gateway::busy_queue::BusyQueueConfig::from_execution(&cfg.execution),
            )
        };
        let emitter = Arc::new(GatewayEventEmitter::with_output_mode(
            event_bus.clone(),
            output_mode,
        ));

        // `chat.send` IS `agent.run` since 7d88f469e: the params already ARE the
        // canonical struct, so the projection is identity except for the one
        // deliberate gate this surface keeps — a caller-supplied `peer_id` must
        // not cross from the chat surface into session identity (Panel has no
        // per-user peer IDs). Everything else — attachments, the model picker,
        // the voice pin, the project_root gate and the surface/authorization
        // metadata — is honored identically on this real-`ExecutionEngine` path
        // and on the Simulated-fallback `AgentRunManager::start_run` by the one
        // shared builder.
        let run_params = AgentRunParams {
            peer_id: None, // Panel has no per-user peer IDs
            ..params
        };
        let stream = run_params.stream;
        let slash_input = run_params.input.clone();
        let mut run_request =
            match alephcore::gateway::handlers::agent::build_run_request_with_services(
                run_id.clone(),
                &session_key,
                run_params,
                Some(&app_config),
                Some(&session_manager),
                agent.config(),
                telecom_lifecycle.as_ref(),
                Some(&event_bus),
            )
            .await
            {
                Ok(r) => r,
                Err(e) => return build_run_error_response(request.id, e),
            };

        if queue_mode.is_some() && run_request.attachments.len() != attachment_count {
            return alephcore::gateway::JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "A draft attachment could not be decoded.",
            );
        }

        // Publish the addressed session before acknowledging success. The request
        // scope is derived from the same metadata used by the queued engine, so
        // the returned incumbent is the canonical ownership record rather than a
        // second readiness flag.
        let metadata = match alephcore::gateway::execution_engine::prepare_session_for_run(
            &agent,
            &run_request,
        )
        .await
        {
            Ok(metadata) if alephcore::gateway::visibility::session_visible(&metadata) => metadata,
            Ok(_) => return alephcore::gateway::visibility::not_found_response(request.id),
            Err(_) => return session_preparation_error_response(request.id),
        };
        let _ = metadata;
        let slash_workspace = run_request
            .workspace_path()
            .map(std::path::Path::to_path_buf);
        engine
            .stamp_slash_mode_in_workspace(
                &slash_input,
                &mut run_request.metadata,
                slash_workspace.as_deref(),
                agent.id(),
            )
            .await;

        // Routing and session preparation can suspend. Check the actual target and the
        // live document again at admission, before a receipt, queue entry or run exists.
        if let Some(submission) = &catalog {
            if !submission.params.as_ref().is_some_and(|p| {
                p["session_key"] == session_key_str && p["message"] == run_request.input
            }) {
                return alephcore::gateway::JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    "Catalog target changed",
                );
            }
            if let Err(response) = alephcore::gateway::handlers::chat::admit_catalog_submission(
                submission,
                Some(session_manager.clone()),
            )
            .await
            {
                return response;
            }
        }
        let accepted = match alephcore::gateway::handlers::agent::accept_message(
            &run_request,
            &metadata,
            retry.as_deref(),
        ) {
            Ok(message) => message,
            Err(error) => {
                return alephcore::gateway::JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    error,
                )
            }
        };
        let message_id = accepted.message_id();
        accepted
            .scope(async {
                // Bind the authorized receipt before the queued execution can begin or the receipt is returned.
                if let Some(mode) = queue_mode {
                    if let Err(error) = spawn_panel_draft(
                        engine,
                        run_request,
                        agent,
                        emitter,
                        busy_cfg,
                        locale,
                        mode,
                        interrupt_run_id.as_deref(),
                        run_only.then_some(run_manager.as_ref()),
                        shell_owners,
                    )
                    .await
                    {
                        return alephcore::gateway::JsonRpcResponse::error(
                            request.id,
                            INVALID_PARAMS,
                            error,
                        );
                    }
                } else if run_only {
                    spawn_queued_chat_run(
                        engine.clone(),
                        run_request,
                        agent,
                        emitter,
                        busy_cfg,
                        locale,
                        "Chat run",
                        &run_manager,
                        shell_owners,
                    )
                    .await;
                } else {
                    spawn_panel_queued_run(
                        engine.clone(),
                        run_request,
                        agent,
                        emitter,
                        busy_cfg,
                        locale,
                        "Chat run",
                        shell_owners,
                    );
                }

                // Auto-topic generation is now handled by ExecutionEngine on first message

                // Return immediate response
                let result = ChatSendResult {
                    message_id,
                    run_id,
                    session_key: session_key_str,
                    streaming: stream,
                    queue_controls,
                };

                alephcore::gateway::JsonRpcResponse::success(request.id, json!(result))
            })
            .await
    };
    alephcore::gateway::handlers::coordination::ChatOrigin::Personal(route_store.as_ref())
        .dispatch(rpc_id, reply, &route_session, None, send)
        .await
}

#[cfg(test)]
mod tests {
    /// Both run-start entry points in this file take a caller-supplied
    /// `session_key`, route it through `AgentRouter`, and start a real run
    /// against the result — so both owe the P1 visibility check, and
    /// `agent.run` shipped without it (final-review finding C1).
    ///
    /// This is a SOURCE pin, not an effect test, and deliberately so: the
    /// effect is only observable by calling these functions, which requires a
    /// live `ExecutionEngine<P, R>` (a provider registry plus a tool
    /// registry), and they live in the binary crate — `alephcore`'s test
    /// surface cannot reach them, and constructing the engine here would test
    /// the engine, not the guard. The repo already uses this technique where
    /// the real wire is invisible to host tests (`queue_row_key`'s
    /// `include_str!` pin on the Panel's `<For>` call — see the root
    /// CLAUDE.md's busy-queue note). What it buys is precise: deleting either
    /// call fails a test by name instead of silently reopening the hole.
    ///
    /// The predicate's own deny/allow/brand-new-key behaviour is covered by
    /// effect tests against a real `SessionStore` in
    /// `alephcore::gateway::visibility`.
    #[test]
    fn both_run_start_paths_check_session_visibility() {
        // Normalize line endings: this file is CRLF on disk on Windows, and
        // `include_str!` hands over the raw bytes. Matching on a bare "\n}"
        // bound against CRLF text silently finds nothing and runs the bound
        // to end-of-file — which is precisely the vacuous pass the
        // "mod tests" assertion below exists to catch, and did catch.
        let src = include_str!("server_init.rs").replace('\r', "");
        let guard = "visibility::existing_session_is_visible";

        for entry in ["handle_run_with_engine", "handle_chat_send_with_engine"] {
            let body = src
                .split_once(&format!("pub async fn {entry}<P, R>"))
                .unwrap_or_else(|| panic!("{entry} must exist in this file"))
                .1;
            // Bound the search to this function: stop at the next `\n}` that
            // closes it, so a sibling's guard can never satisfy this entry.
            let body = body.split("\n}\n").next().unwrap_or(body);
            // The bound is what makes the assertion below non-vacuous, so
            // check it held: this module's own `guard` literal sits after the
            // last function, and an over-long body would swallow it and pass
            // for free.
            assert!(
                !body.contains("mod tests"),
                "{entry}'s body bound leaked past the end of the file — the \
                 assertion below would pass on this module's own source"
            );
            // Assert on the CALL, not the name: the guard string also appears
            // in each function's explanatory comment, so `contains(guard)`
            // alone stays green if someone deletes the `if` block and leaves
            // the comment. The prose mentions end in a backtick, never `(`.
            assert!(
                body.contains(&format!("{guard}(")),
                "{entry} starts a run against a caller-supplied session_key and \
                 must call {guard} before doing so (final-review C1)"
            );
        }
    }
}
