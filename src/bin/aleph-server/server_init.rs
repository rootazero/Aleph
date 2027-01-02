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

    if !alephcore::gateway::handlers::agent::valid_worktree_hint(&request) {
        return alephcore::gateway::JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Invalid worktree session",
        );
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

    if alephcore::gateway::handlers::chat::requires_chat_admission(&session_key) {
        return alephcore::gateway::JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Independent chats require chat.send",
        );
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
    if let Err(error) = accepted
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
            )
        })
        .await
    {
        return alephcore::gateway::JsonRpcResponse::error(request.id, INTERNAL_ERROR, error);
    }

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

    #[cfg(feature = "handoff-bench")]
    let install_timer = alephcore::gateway::handlers::chat::chat_send_timer();
    if !alephcore::gateway::handlers::agent::valid_worktree_hint(&request) {
        return alephcore::gateway::JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Invalid worktree session",
        );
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
    let (decoded, feedback) = match alephcore::gateway::handlers::chat::feedback::decode_live_send(
        reply,
        session_manager.clone(),
    )
    .await
    {
        Ok(active) => active,
        Err(error) => {
            return alephcore::gateway::JsonRpcResponse::error(request.id, INVALID_PARAMS, error)
        }
    };
    let has_feedback = feedback.is_some();
    if let Err(error) = decoded.validate_queue_params() {
        return alephcore::gateway::JsonRpcResponse::error(request.id, INVALID_PARAMS, error);
    }
    let queue_mode = decoded.queue_mode;
    let params = &decoded.agent;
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

    let route = match run_manager.route_chat(&decoded).await {
        Ok(route) => route,
        Err(error) => return error.into_response(request.id),
    };
    let session_key = route.session_key;
    let mut admission = route.admission;
    #[cfg(feature = "handoff-bench")]
    {
        admission = admission.map(install_timer);
    }
    let ChatSendParams {
        agent: params,
        run_only,
        interrupt_run_id,
        ..
    } = decoded;
    let session_key_str = session_key.to_key_string();
    if has_feedback
        && (params.session_key.as_ref() != Some(&session_key_str)
            || admission
                .as_ref()
                .is_some_and(|a| a.first_session().is_some()))
    {
        return alephcore::gateway::JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Workspace target changed",
        );
    }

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
            questions.0.as_deref().filter(|_| !has_feedback),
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

        let agent = if let Some(admission) = admission.as_ref() {
            admission.agent()
        } else {
            let resolved_agent_id = session_key.agent_id().to_string();
            let agent_opt = agent_registry.get(&resolved_agent_id).await;
            if has_feedback
                && !agent_opt
                    .as_ref()
                    .is_some_and(|a| a.id() == resolved_agent_id)
            {
                return alephcore::gateway::JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    "Workspace agent unavailable",
                );
            }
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

        use alephcore::gateway::handlers::workbench::prepare_catalog_session;
        let (metadata, mut witness) = if let Some(first) =
            admission.as_ref().and_then(|a| a.first_session())
        {
            (first.clone(), None)
        } else {
            match prepare_catalog_session(
                session_manager.as_ref(),
                &run_request,
                retry.as_deref(),
                alephcore::gateway::execution_engine::prepare_session_for_run(&agent, &run_request),
            )
            .await
            {
                Ok((metadata, witness))
                    if alephcore::gateway::visibility::session_visible(&metadata) =>
                {
                    (metadata, witness)
                }
                Ok(_) => return alephcore::gateway::visibility::not_found_response(request.id),
                Err(_) => return session_preparation_error_response(request.id),
            }
        };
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
        let accepted = match alephcore::gateway::handlers::agent::accept_chat_message(
            &run_request,
            &metadata,
            retry.as_deref(),
            admission.as_ref(),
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
        if let Some(admission) = admission.as_mut().filter(|a| a.first_session().is_some()) {
            match prepare_catalog_session(
                session_manager.as_ref(),
                &run_request,
                retry.as_deref(),
                admission.publish_first_send(&run_request, &event_bus),
            )
            .await
            {
                Ok(((), published)) => witness = published,
                Err(error) => return error.into_response(request.id),
            }
        }
        let accepted = accepted.bind_workbench_catalog(witness);
        let accepted = match feedback {
            Some(pending) => match accepted.bind_feedback(pending, &run_request).await {
                Ok(accepted) => accepted,
                Err(error) => {
                    return alephcore::gateway::JsonRpcResponse::error(
                        request.id,
                        INVALID_PARAMS,
                        error,
                    )
                }
            },
            None => accepted,
        };
        let message_id = accepted.message_id();
        let agent_binding = admission.as_ref().map(|a| a.binding());
        let registration_id = run_id.clone();
        let registration = accepted.scope(async {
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
                if let Err(error) = spawn_queued_chat_run(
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
                .await
                {
                    return alephcore::gateway::JsonRpcResponse::error(
                        request.id,
                        INTERNAL_ERROR,
                        error,
                    );
                }
            } else if let Err(error) = spawn_panel_queued_run(
                engine.clone(),
                run_request,
                agent,
                emitter,
                busy_cfg,
                locale,
                "Chat run",
                shell_owners,
            ) {
                return alephcore::gateway::JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    error,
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

            let mut receipt = json!(result);
            if let Some(binding) = agent_binding {
                receipt["agent_binding"] = json!(binding);
            }
            alephcore::gateway::JsonRpcResponse::success(request.id, receipt)
        });
        match admission {
            Some(admission) => admission.register(registration_id, registration).await,
            None => registration.await,
        }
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

    #[tokio::test]
    async fn handoff_admission_real_send_rejects_stale_before_registration_and_accepts_current() {
        use super::*;
        use alephcore::gateway::{
            agent_instance::AgentInstanceConfig,
            caller_identity::{CALLER_ROLE, CALLER_USER, CALLER_VERIFIED_USER},
            handlers::{chat::handle_switch_agent, session::handle_create_db},
            protocol::JsonRpcRequest,
            session_store::{
                file_backend::{FileSessionStore, FileSessionStoreConfig},
                SessionStore,
            },
        };
        use serde_json::{json, Value};
        let root = tempfile::tempdir().unwrap();
        // The receipt key belongs to the process home. Isolate it from other tests.
        const CHILD: &str = "ALEPH_TEST_HANDOFF_SEND";
        if std::env::var_os(CHILD).is_none() {
            let name = std::thread::current().name().unwrap().to_owned();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &name, "--test-threads=1"])
                .env(CHILD, "1")
                .env("ALEPH_HOME", root.path())
                .env("HOME", root.path())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout} {}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        alephcore::gateway::busy_queue::durable::init(root.path().join("busy_queue"));
        struct NoTools;
        impl alephcore::executor::ToolRegistry for NoTools {
            fn get_tool(&self, _: &str) -> Option<&alephcore::tool_metadata::UnifiedTool> {
                None
            }
            fn execute_tool(
                &self,
                _: &str,
                _: Value,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = alephcore::error::Result<Value>> + Send + '_>,
            > {
                unreachable!("admission does not invoke tools")
            }
        }
        // The isolated server must have the same journal as a booted Gateway.
        let journal = rusqlite::Connection::open_in_memory().unwrap();
        alephcore::session::store::migrate_add_session_events(&journal).unwrap();
        let events = Arc::new(alephcore::session::store::SqliteEventStore::new(journal));
        alephcore::session::service::set_global_session_service(Arc::new(
            alephcore::session::InProcessActorSessionService::new(events),
        ));
        let sessions: Arc<dyn SessionStore> = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: root.path().join("chats"),
                ..Default::default()
            })
            .unwrap(),
        );
        let agents = Arc::new(AgentRegistry::new());
        for id in ["main", "second"] {
            agents
                .register_config(
                    AgentInstanceConfig {
                        agent_id: id.into(),
                        workspace: root.path().join(id),
                        agent_dir: root.path().join("agents").join(id),
                        ..Default::default()
                    },
                    sessions.clone(),
                )
                .await;
        }
        let providers = Arc::new(alephcore::thinker::SingleProviderRegistry::new(
            alephcore::providers::create_mock_provider(),
        ));
        let engine = Arc::new(ExecutionEngine::new(
            Default::default(),
            providers.clone(),
            Arc::new(NoTools),
        ));
        let bus = Arc::new(GatewayEventBus::new());
        let router = Arc::new(AgentRouter::new());
        let runs = Arc::new(
            AgentRunManager::new(router.clone(), bus.clone(), agents.clone(), engine.clone())
                .with_session_store(sessions.clone()),
        );
        let request =
            |method: &str, params| JsonRpcRequest::with_id(method, Some(params), json!(1));
        let tasks = Arc::new(
            alephcore::tasks::coordination::store::SqliteCoordTaskStore::new(
                rusqlite::Connection::open_in_memory().unwrap(),
            ),
        );
        let check = async {
            let dispatch = |params| {
                handle_chat_send_with_engine(
                    request("chat.send", params),
                    None,
                    engine.clone(),
                    bus.clone(),
                    agents.clone(),
                    Arc::new(tokio::sync::RwLock::new(Default::default())),
                    None,
                    providers.clone(),
                    sessions.clone(),
                    None,
                    runs.clone(),
                    (None, tasks.clone()),
                )
            };
            // Both production entry points must reject forged hints before
            // routing, creating a session, or registering a run.
            for field in ["worktree_id", "worktree_root", "worktree_session"] {
                let mut params = json!({"session_key":"agent:main:ordinary", "input":"hello"});
                params[field] = json!("forged");
                let run = handle_run_with_engine(
                    request("agent.run", params.clone()),
                    engine.clone(),
                    bus.clone(),
                    router.clone(),
                    agents.clone(),
                    Arc::new(tokio::sync::RwLock::new(Default::default())),
                    None,
                    sessions.clone(),
                    None,
                )
                .await;
                let chat = dispatch(params).await;
                for response in [run, chat] {
                    assert_eq!(response.error.unwrap().message, "Invalid worktree session");
                }
            }
            assert!(sessions
                .list_sessions(Default::default())
                .await
                .unwrap()
                .is_empty());
            for params in [
                json!({"message":"hi", "independent_chat":true,
                    "model_override":{"kind":"qualified","provider":"missing","model":"removed"}}),
                json!({"message":"/workflow run", "independent_chat":true}),
            ] {
                assert!(dispatch(params).await.error.is_some());
                assert!(sessions
                    .list_sessions(Default::default())
                    .await
                    .unwrap()
                    .is_empty());
            }
            let first = dispatch(json!({"message":"hello", "independent_chat":true}))
                .await
                .result
                .unwrap();
            let first_key = first["session_key"].as_str().unwrap();
            let original = first["message_id"].as_str().unwrap();
            let retry = |revision| {
                json!({"message":"hello", "session_key":first_key,
                "expected_revision":revision, "retry_message_id":original})
            };
            assert_eq!(
                dispatch(retry(0)).await.result.unwrap()["message_id"],
                original
            );
            // Install later revisions without depending on the mock worker's completion time.
            for (revision, agent) in [(1, "second"), (2, "main")] {
                sessions
                    .switch_chat_agent(&aleph_protocol::chat_handoff::SwitchAgent {
                        session_key: first_key.into(),
                        agent_id: agent.into(),
                        expected_revision: revision - 1,
                        request_id: format!("retry-{revision}"),
                    })
                    .await
                    .unwrap();
                assert!(dispatch(retry(revision)).await.error.is_some());
                let fallback = alephcore::gateway::handlers::chat::handle_send(
                    request("chat.send", retry(revision)),
                    runs.clone(),
                )
                .await;
                assert!(fallback.error.is_some());
                let fresh = dispatch(json!({"message":"hello", "session_key":first_key,
                    "expected_revision":revision}))
                .await
                .result
                .unwrap();
                assert_eq!(fresh["agent_binding"]["agent_id"], agent);
                assert_ne!(fresh["message_id"].as_str().unwrap(), original);
            }
            let created = handle_create_db(
                request("session.create", json!({"independent_chat":true})),
                sessions.clone(),
                Some(runs.clone()),
            )
            .await
            .result
            .unwrap();
            let key = created["session_key"].as_str().unwrap();
            let changed = handle_switch_agent(request("chat.switch_agent", json!({"session_key":key, "agent_id":"second", "expected_revision":0, "request_id":"change"})), runs.clone()).await.result.unwrap();
            agents.remove("main").await;
            let send = |expected| {
                handle_chat_send_with_engine(
                    request(
                        "chat.send",
                        json!({"session_key":key, "message":"hello", "expected_revision":expected}),
                    ),
                    None,
                    engine.clone(),
                    bus.clone(),
                    agents.clone(),
                    Arc::new(tokio::sync::RwLock::new(Default::default())),
                    None,
                    providers.clone(),
                    sessions.clone(),
                    None,
                    runs.clone(),
                    (None, tasks.clone()),
                )
            };
            assert_eq!(
                send(0).await.error.unwrap().data.unwrap()["reason"],
                "conflict"
            );
            assert!(alephcore::gateway::busy_queue::pending_for(key).is_empty());
            assert!(runs.active_run_for_session(key).is_none());
            let accepted = send(1).await.result.unwrap();
            assert_eq!(accepted["agent_binding"], changed);
            assert_eq!(accepted["agent_binding"]["agent_id"], "second");
            assert_eq!(accepted["session_key"], key);
            assert!(accepted["run_id"].is_string());
        };
        alephcore::scope::with_scope(
            Some(alephcore::scope::ScopeAttribution::personal("alice")),
            CALLER_ROLE.scope(
                Some("member".into()),
                CALLER_USER.scope(
                    Some("alice".into()),
                    CALLER_VERIFIED_USER.scope(Some("alice".into()), check),
                ),
            ),
        )
        .await;
    }
}
