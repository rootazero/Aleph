use super::{config_handlers, workspace_handlers, AgentEnvStore, Arc, GatewayServer};
use alephcore::gateway::AgentRegistry;

pub(in crate::commands::start) fn register_workspace_handlers(
    server: &mut GatewayServer,
    workspace_manager: &Arc<AgentEnvStore>,
    // Runtime registry used to reject a bind to a non-existent agent, matching
    // the `agent_switch` tool. `None` on a minimal server → bind stays unchecked.
    agent_registry: Option<&Arc<AgentRegistry>>,
    // Event bus for Bound/Unbound lifecycle events (Panel cross-surface sync).
    event_bus: &Arc<alephcore::gateway::event_bus::GatewayEventBus>,
    daemon: bool,
) {
    register_handler!(
        server,
        "workspace.create",
        workspace_handlers::handle_create,
        workspace_manager
    );
    register_handler!(
        server,
        "workspace.list",
        workspace_handlers::handle_list,
        workspace_manager
    );
    register_handler!(
        server,
        "workspace.get",
        workspace_handlers::handle_get,
        workspace_manager
    );
    register_handler!(
        server,
        "workspace.update",
        workspace_handlers::handle_update,
        workspace_manager
    );
    register_handler!(
        server,
        "workspace.archive",
        workspace_handlers::handle_archive,
        workspace_manager
    );
    register_handler!(
        server,
        "workspace.unarchive",
        workspace_handlers::handle_unarchive,
        workspace_manager
    );
    // Hand-wired (not the `register_handler!` macro) because the handler takes
    // an `Option<Arc<AgentRegistry>>` — the macro only threads required `Arc`s.
    {
        let workspace_manager = Arc::clone(workspace_manager);
        let agent_registry = agent_registry.cloned();
        let event_bus = Arc::clone(event_bus);
        server
            .handlers_mut()
            .register("channels.set_agent", move |req| {
                let workspace_manager = Arc::clone(&workspace_manager);
                let agent_registry = agent_registry.clone();
                let event_bus = Arc::clone(&event_bus);
                async move {
                    workspace_handlers::handle_set_agent(
                        req,
                        workspace_manager,
                        agent_registry,
                        Some(event_bus),
                    )
                    .await
                }
            });
    }
    register_handler!(
        server,
        "agents.bindings",
        workspace_handlers::handle_agent_bindings,
        workspace_manager
    );

    if !daemon {
        println!("Workspace methods:");
        println!("  - workspace.create    : Create a new workspace");
        println!("  - workspace.list      : List all workspaces");
        println!("  - workspace.get       : Get workspace by ID");
        println!("  - workspace.update    : Update workspace metadata");
        println!("  - workspace.archive   : Archive (soft-delete) a workspace");
        println!("  - workspace.unarchive : Restore an archived workspace");
        println!("  - channels.set_agent  : Bind or unbind an agent to a channel");
        println!("  - agents.bindings     : Get all agent->channel bindings");
        println!();
    }
}

// ─── register_projects_handlers ──────────────────────────────────────────────

/// Wire the project rooms surface (`~/.aleph/data/projects.db`).
///
/// One table, two views: the same rows back the desktop Panel's "Enter
/// Project" picker (list / add an existing folder / create a blank one /
/// remove / touch / get) and the P2 project room (create / rename / archive /
/// roster). `users_store` is the SAME `SecurityStore` Arc `users.*` and
/// connect auth use — the roster verbs need it to reject a member id that
/// names no active principal, and to let an org admin act as owner.
pub(in crate::commands::start) fn register_projects_handlers(
    server: &mut GatewayServer,
    project_store: &Arc<alephcore::projects::ProjectStore>,
    users_store: &Arc<alephcore::gateway::security::SecurityStore>,
    config: &Arc<tokio::sync::RwLock<alephcore::Config>>,
    // `projects.changed` push topic (Task 6): sidebar project list + an open
    // room's page both re-fetch on it. The same bus every other
    // `notify_*_changed` family (`teams.*`, `workspace.*`) publishes through.
    event_bus: &Arc<alephcore::gateway::event_bus::GatewayEventBus>,
    // `projects.channel.bind` rescopes the bound conversation's EXISTING
    // session row into the room. Without that the binding splits in two: the
    // run takes the room scope while the row keeps `personal:<first speaker>`,
    // so the group stays invisible in every other member's session list. The
    // same `Arc` `register_session_handlers` gets — a second store here would
    // rescope rows nothing else reads.
    session_store: &Arc<dyn alephcore::gateway::session_store::SessionStore>,
    // The event-plane ownership cache `handle_bind` invalidates for every
    // session row `rescope_existing_transcript` moves, so the rest of the
    // room's roster stops being denied their own conversation's live frames
    // right after the bind — see `event_visibility::EventVisibilityIndex::forget_session`.
    event_visibility: &Arc<alephcore::gateway::event_visibility::EventVisibilityIndex>,
    daemon: bool,
) {
    use alephcore::gateway::handlers::projects as projects_handlers;
    use alephcore::gateway::handlers::projects_channel as projects_channel_handlers;

    register_handler!(
        server,
        "projects.list",
        projects_handlers::handle_list,
        project_store,
        users_store
    );
    register_handler!(
        server,
        "projects.add",
        projects_handlers::handle_add,
        project_store,
        users_store,
        event_bus
    );
    {
        let project_store = project_store.clone();
        let users_store = users_store.clone();
        let event_bus = event_bus.clone();
        let config = config.clone();
        server
            .handlers_mut()
            .register("projects.create_blank", move |req| {
                let project_store = project_store.clone();
                let users_store = users_store.clone();
                let event_bus = event_bus.clone();
                let config = config.clone();
                async move {
                    projects_handlers::handle_create_blank(
                        req,
                        project_store,
                        users_store,
                        event_bus,
                        Some(config),
                    )
                    .await
                }
            });
    }
    register_handler!(
        server,
        "projects.remove",
        projects_handlers::handle_remove,
        project_store,
        users_store,
        event_bus
    );
    register_handler!(
        server,
        "projects.touch",
        projects_handlers::handle_touch,
        project_store
    );
    register_handler!(
        server,
        "projects.get",
        projects_handlers::handle_get,
        project_store,
        users_store
    );
    register_handler!(
        server,
        "projects.create",
        projects_handlers::handle_create,
        project_store,
        users_store,
        event_bus
    );
    register_handler!(
        server,
        "projects.rename",
        projects_handlers::handle_rename,
        project_store,
        users_store,
        event_bus
    );
    register_handler!(
        server,
        "projects.archive",
        projects_handlers::handle_archive,
        project_store,
        users_store,
        event_bus
    );
    register_handler!(
        server,
        "projects.bind_workspace",
        projects_handlers::handle_bind_workspace,
        project_store,
        users_store,
        event_bus
    );
    register_handler!(
        server,
        "projects.member.add",
        projects_handlers::handle_member_add,
        project_store,
        users_store,
        event_bus
    );
    register_handler!(
        server,
        "projects.member.remove",
        projects_handlers::handle_member_remove,
        project_store,
        users_store,
        event_bus
    );
    register_handler!(
        server,
        "projects.member.list",
        projects_handlers::handle_member_list,
        project_store
    );
    register_handler!(
        server,
        "projects.room_session",
        projects_handlers::handle_room_session,
        project_store
    );

    // `projects.channel.*`. `bind` and `unbind` are admin-gated in
    // `method_admin::ADMIN_METHODS` — the exposure runs outward, and
    // `bind_conversation`'s already-bound conflict message names the owning
    // project id. `list` is open and narrowed to the roster by `gate_project`.
    register_handler!(
        server,
        "projects.channel.bind",
        projects_channel_handlers::handle_bind,
        project_store,
        session_store,
        event_bus,
        event_visibility
    );
    register_handler!(
        server,
        "projects.channel.unbind",
        projects_channel_handlers::handle_unbind,
        project_store,
        event_bus
    );
    register_handler!(
        server,
        "projects.channel.list",
        projects_channel_handlers::handle_list,
        project_store
    );

    if !daemon {
        println!("Project methods:");
        println!("  - projects.list          : List my projects (sorted by last_used_at)");
        println!("  - projects.add           : Register an existing folder as a project");
        println!("  - projects.create_blank  : Create + register a new empty folder");
        println!("  - projects.create        : Create an unbound project room");
        println!("  - projects.get           : Fetch a single project by ID");
        println!("  - projects.rename        : Rename a project (owner/admin)");
        println!(
            "  - projects.archive       : Archive a project, keeping its roster (owner/admin)"
        );
        println!("  - projects.remove        : Drop a project entry (does not delete the folder)");
        println!("  - projects.touch         : Bump last_used_at for a project");
        println!(
            "  - projects.bind_workspace: Point a room at a folder, or unbind it (owner/admin)"
        );
        println!("  - projects.member.add    : Add a user to a project roster (owner/admin)");
        println!("  - projects.member.remove : Remove a user from a project roster (owner/admin)");
        println!("  - projects.member.list   : List a project's roster");
        println!("  - projects.room_session  : Get-or-create the room's shared chat session key");
        println!(
            "  - projects.channel.bind  : Bind a channel group conversation to a room (operator)"
        );
        println!("  - projects.channel.unbind: Release a bound conversation (operator)");
        println!("  - projects.channel.list  : List a room's bound conversations");
        println!();
    }
}

// ─── register_fs_handlers ────────────────────────────────────────────────────

/// Wire the cross-platform directory-browse RPCs (`fs.*`) used by the
/// Panel's `<DirectoryBrowser />`. Scope is gated by
/// `[projects].allowed_roots`; see `gateway::handlers::fs` for safety
/// surface details.
pub(in crate::commands::start) fn register_fs_handlers(
    server: &mut GatewayServer,
    config: &Arc<tokio::sync::RwLock<alephcore::Config>>,
    daemon: bool,
) {
    use alephcore::gateway::handlers::fs as fs_handlers;

    register_handler!(
        server,
        "fs.allowed_roots",
        fs_handlers::handle_allowed_roots,
        config
    );
    register_handler!(server, "fs.home_dir", fs_handlers::handle_home_dir);
    register_handler!(server, "fs.list_dir", fs_handlers::handle_list_dir, config);
    register_handler!(
        server,
        "fs.create_dir",
        fs_handlers::handle_create_dir,
        config
    );
    register_handler!(
        server,
        "fs.read_file",
        fs_handlers::handle_read_file,
        config
    );

    if !daemon {
        println!("Filesystem-browse methods (scoped by [projects].allowed_roots):");
        println!("  - fs.allowed_roots : List configured browseable roots");
        println!("  - fs.home_dir      : Server's $HOME (for default start path)");
        println!("  - fs.list_dir      : List subdirectories + files at a path");
        println!("  - fs.create_dir    : Create a subdirectory inside an allowed root");
        println!("  - fs.read_file     : Read a file's text content (size-capped)");
        println!();
    }
}

// ─── register_config_handlers ────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
pub(in crate::commands::start) fn register_config_handlers(
    server: &mut GatewayServer,
    fetch_context: Arc<alephcore::gateway::handlers::fetch_config::FetchContext>,
    config: Arc<tokio::sync::RwLock<alephcore::Config>>,
    config_patcher: Arc<alephcore::ConfigPatcher>,
    terminal_source: Arc<alephcore::capability::tool_adapters::TerminalCapabilitySource>,
    event_bus: Arc<alephcore::gateway::event_bus::GatewayEventBus>,
    multi_registry: Option<Arc<alephcore::MultiProviderRegistry>>,
    generation_registry: Arc<
        alephcore::sync_primitives::RwLock<alephcore::generation::GenerationProviderRegistry>,
    >,
    shared_token_mgr: Arc<alephcore::gateway::security::SharedTokenManager>,
    acp_manager: Option<Arc<alephcore::acp::manager::AcpAdapterManager>>,
    mcp_handle: Option<alephcore::mcp::manager::McpManagerHandle>,
    browser_provider: alephcore::gateway::browser_provider::BrowserProviderRuntime,
) -> Arc<alephcore::ConfigPatcher> {
    use alephcore::gateway::handlers::behavior_config;
    use alephcore::gateway::handlers::browser_config;
    use alephcore::gateway::handlers::config::handle_get_full_config;
    use alephcore::gateway::handlers::diagnostics;
    use alephcore::gateway::handlers::embedding_providers;
    use alephcore::gateway::handlers::execution_config;
    use alephcore::gateway::handlers::fetch_config;
    use alephcore::gateway::handlers::general_config;
    use alephcore::gateway::handlers::generation_config;
    use alephcore::gateway::handlers::generation_providers;
    use alephcore::gateway::handlers::memory_config;
    use alephcore::gateway::handlers::providers;
    use alephcore::gateway::handlers::rerank_config;
    use alephcore::gateway::handlers::search_config;
    use alephcore::gateway::handlers::security_config;
    use alephcore::gateway::handlers::voice;
    use alephcore::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, SERVICE_UNAVAILABLE};

    // Config CRUD
    if let Some(registry) = &multi_registry {
        config_patcher.bind_llm_registry(registry);
    }
    {
        let config = Arc::clone(&config);
        let vault = Arc::clone(&shared_token_mgr);
        server.handlers_mut().register("config.get", move |req| {
            handle_get_full_config(
                req,
                config.clone(),
                vault.clone(),
                Some(terminal_source.clone()),
            )
        });
    }
    server.register_config_patch_handler(config_patcher.clone(), shared_token_mgr.clone());

    // Unified self-diagnosis engine over RPC — the daemon-side battery the
    // `aleph doctor` CLI and the Panel consume instead of duplicating checks
    // client-side. `fix=true` applies mechanical repairs only.
    // Hand-rolled rather than `register_handler!`: the macro `Arc::clone`s every
    // context arg, and the MCP handle is an `Option<_>` (absent when no server
    // is configured), not an `Arc`.
    {
        let config = Arc::clone(&config);
        let vault = Arc::clone(&shared_token_mgr);
        let mcp = mcp_handle.clone();
        server
            .handlers_mut()
            .register("diagnostics.run", move |req| {
                let config = Arc::clone(&config);
                let vault = Arc::clone(&vault);
                let mcp = mcp.clone();
                async move { diagnostics::handle_run(req, config, vault, mcp).await }
            });
    }

    // Global tool permissions
    register_handler!(
        server,
        "config.get_tool_permissions",
        config_handlers::handle_get_tool_permissions,
        config
    );
    register_handler!(
        server,
        "config.update_tool_permissions",
        config_handlers::handle_update_tool_permissions,
        config,
        event_bus
    );

    // Providers (vault-backed API key storage)
    register_handler!(
        server,
        "providers.list",
        providers::handle_list,
        config,
        shared_token_mgr
    );
    register_handler!(
        server,
        "providers.get",
        providers::handle_get,
        config,
        shared_token_mgr
    );
    // create/delete register into / remove from the live registry when present,
    // so a provider added/removed at runtime is usable and an auto-derived
    // failover fallback without a restart (mirrors setDefault's hot path).
    if let Some(ref registry) = multi_registry {
        register_handler!(
            server,
            "providers.create",
            providers::handle_create_hot,
            config,
            event_bus,
            shared_token_mgr,
            registry
        );
    } else {
        register_handler!(
            server,
            "providers.create",
            providers::handle_create,
            config,
            event_bus,
            shared_token_mgr
        );
    }
    // update also hot-reloads the runtime provider instance when a registry is
    // available, so Panel edits to protocol/base_url/model take effect immediately.
    if let Some(ref registry) = multi_registry {
        register_handler!(
            server,
            "providers.update",
            providers::handle_update_hot,
            config,
            event_bus,
            shared_token_mgr,
            registry
        );
    } else {
        register_handler!(
            server,
            "providers.update",
            providers::handle_update,
            config,
            event_bus,
            shared_token_mgr
        );
    }
    if let Some(ref registry) = multi_registry {
        register_handler!(
            server,
            "providers.delete",
            providers::handle_delete_hot,
            config,
            event_bus,
            shared_token_mgr,
            registry
        );
    } else {
        register_handler!(
            server,
            "providers.delete",
            providers::handle_delete,
            config,
            event_bus,
            shared_token_mgr
        );
    }
    register_handler!(
        server,
        "providers.model_policy.get",
        providers::handle_model_policy_get,
        config
    );
    register_handler!(
        server,
        "providers.model_policy.update",
        providers::handle_model_policy_update,
        config,
        event_bus
    );
    // providers.setDefault needs the swappable registry for hot-switching.
    // Pass vault so the runtime swap can inject api_key from vault into the cloned ProviderConfig
    // (api_key is #[serde(skip)] and never lives on disk).
    if let Some(ref registry) = multi_registry {
        register_handler!(
            server,
            "providers.setDefault",
            providers::handle_set_default,
            config,
            event_bus,
            registry,
            shared_token_mgr
        );
    } else {
        // Fallback: config-only update without runtime provider swap
        register_handler!(
            server,
            "providers.setDefault",
            providers::handle_set_default_config_only,
            config,
            event_bus
        );
    }
    register_handler!(
        server,
        "providers.test",
        providers::handle_test,
        config,
        shared_token_mgr
    );
    // Chat-window provider/model picker — joins built-in chat presets with
    // per-user credential state so the panel can render a credential-aware
    // selector without round-tripping through providers.list + catalog.
    register_handler!(
        server,
        "providers.catalog",
        providers::handle_catalog,
        config,
        shared_token_mgr
    );
    // Concurrent liveness sweep over all configured providers (read-only —
    // Panel surface). Reuses the single-provider probe. `aleph doctor` no
    // longer calls this directly; it consumes the same probe results via the
    // engine's `providers/connectivity` check over `diagnostics.run`.
    register_handler!(
        server,
        "providers.healthcheck",
        providers::handle_healthcheck,
        config,
        shared_token_mgr
    );
    // On-demand model discovery: asks each configured provider for its live
    // `/models` list. Operator-facing half of `model_catalog::discovery`; the
    // model-facing half is the `list_models` tool's `refresh` argument.
    register_handler!(
        server,
        "providers.modelsRefresh",
        providers::handle_models_refresh,
        config,
        shared_token_mgr
    );

    // Memory config
    register_handler!(
        server,
        "memory_config.get",
        memory_config::handle_get,
        config
    );
    register_handler!(
        server,
        "memory_config.summary",
        memory_config::handle_summary,
        config
    );
    register_handler!(
        server,
        "memory_config.update",
        memory_config::handle_update,
        config_patcher,
        event_bus
    );

    // Rerank config (dedicated handlers, API key in vault)
    register_handler!(
        server,
        "rerank_config.get",
        rerank_config::handle_get,
        config,
        shared_token_mgr
    );
    register_handler!(
        server,
        "rerank_config.update",
        rerank_config::handle_update,
        config,
        event_bus,
        shared_token_mgr
    );
    register_handler!(
        server,
        "rerank_config.test",
        rerank_config::handle_test,
        config,
        shared_token_mgr
    );

    // Security config
    register_handler!(
        server,
        "security_config.get",
        security_config::handle_get,
        config_patcher
    );
    register_handler!(
        server,
        "security_config.update",
        security_config::handle_update,
        config_patcher,
        event_bus
    );
    // Generation providers (vault-backed API key storage)
    let generation_writer = Arc::new(generation_providers::GenerationWriter::new(
        shared_token_mgr.clone(),
        generation_registry,
    ));
    register_handler!(
        server,
        "generation_providers.list",
        generation_providers::handle_list,
        config,
        shared_token_mgr
    );
    register_handler!(
        server,
        "generation_providers.get",
        generation_providers::handle_get,
        config,
        shared_token_mgr
    );
    register_handler!(
        server,
        "generation_providers.create",
        generation_providers::handle_create,
        config,
        event_bus,
        generation_writer
    );
    register_handler!(
        server,
        "generation_providers.update",
        generation_providers::handle_update,
        config,
        event_bus,
        generation_writer
    );
    register_handler!(
        server,
        "generation_providers.delete",
        generation_providers::handle_delete,
        config,
        event_bus,
        generation_writer
    );
    register_handler!(
        server,
        "generation_providers.setDefault",
        generation_providers::handle_set_default,
        config,
        event_bus,
        generation_writer
    );
    register_handler!(
        server,
        "generation_providers.test",
        generation_providers::handle_test_connection,
        config,
        generation_writer
    );
    register_handler!(
        server,
        "generation_providers.voices",
        generation_providers::handle_voices,
        config,
        generation_writer
    );
    register_handler!(
        server,
        "generation_providers.list_presets",
        generation_providers::handle_list_presets
    );

    // Panel mic button → browser-recorded audio → STT transcription.
    // Reuses the transcription provider resolved above for inbound voice.
    register_handler!(
        server,
        "voice.transcribe",
        voice::handle_transcribe,
        config,
        shared_token_mgr
    );

    // Streaming STT: Panel frames → backend WS → voice.transcribe.delta events.
    // One shared registry tracks all active streams (Arc for the macro's clone).
    let stream_registry = Arc::new(alephcore::gateway::voice::streaming::StreamRegistry::default());
    let connections = server.connections.clone();
    register_handler!(
        server,
        "voice.stream.start",
        voice::handle_stream_start,
        config,
        event_bus,
        stream_registry,
        connections
    );
    register_handler!(
        server,
        "voice.stream.audio",
        voice::handle_stream_audio,
        stream_registry
    );
    register_handler!(
        server,
        aleph_protocol::panel_voice::VOICE_STREAM_FINISH_METHOD,
        voice::handle_stream_finish,
        stream_registry
    );
    register_handler!(
        server,
        "voice.stream.stop",
        voice::handle_stream_stop,
        stream_registry
    );

    // Keep the RPC available for raw passthrough even without an LLM registry.
    {
        let config = Arc::clone(&config);
        server.handlers_mut().register("voice.format", move |req| {
            voice::handle_format(req, config.clone(), multi_registry.clone())
        });
    }

    // Embedding providers (vault-backed API key storage)
    register_handler!(
        server,
        "embedding_providers.list",
        embedding_providers::handle_list,
        config,
        shared_token_mgr
    );
    register_handler!(
        server,
        "embedding_providers.get",
        embedding_providers::handle_get,
        config,
        shared_token_mgr
    );
    register_handler!(
        server,
        "embedding_providers.add",
        embedding_providers::handle_add,
        config,
        event_bus,
        shared_token_mgr
    );
    register_handler!(
        server,
        "embedding_providers.update",
        embedding_providers::handle_update,
        config,
        event_bus,
        shared_token_mgr
    );
    register_handler!(
        server,
        "embedding_providers.remove",
        embedding_providers::handle_remove,
        config,
        event_bus,
        shared_token_mgr
    );
    register_handler!(
        server,
        "embedding_providers.setActive",
        embedding_providers::handle_set_active_with_vault,
        config,
        event_bus,
        shared_token_mgr
    );
    register_handler!(
        server,
        "embedding_providers.test",
        embedding_providers::handle_test,
        config,
        shared_token_mgr
    );
    register_handler!(
        server,
        "embedding_providers.presets",
        embedding_providers::handle_presets
    );

    // General config
    register_handler!(
        server,
        "general_config.get",
        general_config::handle_get,
        config
    );
    register_handler!(
        server,
        "general_config.update",
        general_config::handle_update,
        config,
        event_bus
    );

    // Browser config
    register_handler!(
        server,
        "browser_config.get",
        browser_config::handle_get,
        config
    );
    let browser_config_state = config.clone();
    let browser_config_events = event_bus.clone();
    server
        .handlers_mut()
        .register("browser_config.update", move |request| {
            let config = browser_config_state.clone();
            let event_bus = browser_config_events.clone();
            let provider = browser_provider.clone();
            async move {
                browser_config::handle_update(request, config, event_bus, Some(provider)).await
            }
        });

    // Behavior config
    register_handler!(
        server,
        "behavior_config.get",
        behavior_config::handle_get,
        config
    );
    register_handler!(
        server,
        "behavior_config.update",
        behavior_config::handle_update,
        config,
        event_bus
    );

    // Generation config
    register_handler!(
        server,
        "generation_config.get",
        generation_config::handle_get,
        config
    );
    register_handler!(
        server,
        "generation_config.update",
        generation_config::handle_update,
        config,
        event_bus
    );

    // Search config (vault-backed API key storage)
    register_handler!(
        server,
        "search_config.get",
        search_config::handle_get,
        config,
        shared_token_mgr
    );
    register_handler!(
        server,
        "search_config.update",
        search_config::handle_update,
        config,
        event_bus,
        fetch_context
    );
    register_handler!(
        server,
        "search_config.test",
        search_config::handle_test,
        config,
        shared_token_mgr
    );
    register_handler!(
        server,
        "search_config.deleteBackend",
        search_config::handle_delete_backend,
        config,
        event_bus,
        fetch_context
    );

    // Fetch config (vault-backed API key storage)
    register_handler!(
        server,
        "fetch_config.get",
        fetch_config::handle_get,
        config,
        fetch_context
    );
    register_handler!(
        server,
        "fetch_config.update",
        fetch_config::handle_update,
        config,
        event_bus,
        fetch_context
    );
    register_handler!(
        server,
        "fetch_config.test",
        fetch_config::handle_test,
        config,
        fetch_context
    );

    // Execution config
    let subagents = server.subagents();
    register_handler!(
        server,
        "execution_config.get",
        execution_config::handle_get,
        config
    );
    server.handlers_mut().register("execution_config.update", {
        let config = config.clone();
        let event_bus = event_bus.clone();
        move |request| {
            let config = config.clone();
            let event_bus = event_bus.clone();
            let subagents = subagents.clone();
            async move {
                execution_config::handle_update_with_subagents(
                    request, config, event_bus, subagents,
                )
                .await
            }
        }
    });

    // ACP harness config. The manager-dependent verbs are registered even when
    // the manager is absent: with `[acp] enabled = false` this deployment must
    // answer the typed `SERVICE_UNAVAILABLE` contract, not `-32601`, so a client
    // that switches on the error code can tell "feature off on this deployment"
    // from "server built wrong" — the split `memory.curated.*` already makes.
    {
        use alephcore::gateway::handlers::acp_config;

        // Stateless verbs: they need no manager, so they are available either way.
        register_handler!(server, "acp.presets", acp_config::handle_presets);
        register_handler!(server, "acp.presets_meta", acp_config::handle_presets_meta);

        if let Some(ref acp) = acp_manager {
            register_handler!(server, "acp.list", acp_config::handle_list, acp, config);
            register_handler!(server, "acp.get", acp_config::handle_get, acp, config);
            register_handler!(
                server,
                "acp.create",
                acp_config::handle_create,
                acp,
                config,
                event_bus
            );
            register_handler!(
                server,
                "acp.update",
                acp_config::handle_update,
                acp,
                config,
                event_bus
            );
            register_handler!(
                server,
                "acp.delete",
                acp_config::handle_delete,
                acp,
                config,
                event_bus
            );
            register_handler!(server, "acp.test", acp_config::handle_test, acp);
            register_handler!(
                server,
                "acp.set_enabled",
                acp_config::handle_set_enabled,
                acp,
                config,
                event_bus
            );
            register_handler!(
                server,
                "acp.sessions.list",
                acp_config::handle_sessions_list,
                acp
            );
            register_handler!(
                server,
                "acp.sessions.cancel",
                acp_config::handle_sessions_cancel,
                acp
            );
            register_handler!(
                server,
                "acp.sessions.shutdown",
                acp_config::handle_sessions_shutdown,
                acp
            );
        } else {
            let unavailable = |request: JsonRpcRequest| async move {
                JsonRpcResponse::error(
                    request.id,
                    SERVICE_UNAVAILABLE,
                    "acp_unavailable".to_owned(),
                )
            };
            server.handlers_mut().register("acp.list", unavailable);
            server.handlers_mut().register("acp.get", unavailable);
            server.handlers_mut().register("acp.create", unavailable);
            server.handlers_mut().register("acp.update", unavailable);
            server.handlers_mut().register("acp.delete", unavailable);
            server.handlers_mut().register("acp.test", unavailable);
            server
                .handlers_mut()
                .register("acp.set_enabled", unavailable);
            server
                .handlers_mut()
                .register("acp.sessions.list", unavailable);
            server
                .handlers_mut()
                .register("acp.sessions.cancel", unavailable);
            server
                .handlers_mut()
                .register("acp.sessions.shutdown", unavailable);
        }
    }

    // Hand the patcher back to the caller so it can late-bind `self_config`
    // (see `BuiltinToolRegistry::set_config_patcher`).
    config_patcher
}

// ─── register_voice_capability_handlers ──────────────────────────────────────

/// Wire the Panel's native voice-capture + TTS-playback RPCs.
///
/// - `voice.record_start` / `voice.record_stop` proxy the desktop bridge's
///   native `AVFoundation` recorder — the macOS path used when the unsigned
///   `WKWebView` cannot reach `getUserMedia`. Capture only; the bytes go back to
///   the Panel which posts them to `voice.transcribe`.
/// - `voice.synthesize` reuses the channel TTS path so the Panel can play the
///   agent's reply back as speech.
///
/// Capture and playback are endpoint I/O (R1/R6); STT/LLM/TTS stay in the core.
pub(in crate::commands::start) fn register_voice_capability_handlers(
    server: &mut GatewayServer,
    config: Arc<tokio::sync::RwLock<alephcore::Config>>,
    // `alephcore::sync_primitives::RwLock` to match `AgentResult.generation_registry`
    // (`alephcore::sync_primitives::RwLock`); the handler snapshots it under
    // the sync lock, so no guard is held across an await.
    generation_registry: Option<
        Arc<alephcore::sync_primitives::RwLock<alephcore::generation::GenerationProviderRegistry>>,
    >,
    shared_token_mgr: Arc<alephcore::gateway::security::SharedTokenManager>,
    #[cfg(target_os = "macos")] offline_speech_root: Option<std::path::PathBuf>,
    #[cfg(target_os = "linux")] installation: Option<aleph_desktop_linux::OfflineSttInstallation>,
) {
    use alephcore::gateway::handlers::voice;
    use alephcore::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, SERVICE_UNAVAILABLE};

    #[cfg(target_os = "linux")]
    let offline_stt_mounted = installation.is_some();
    #[cfg(target_os = "windows")]
    let offline_worker = match std::env::current_exe() {
        Ok(executable) if executable.is_absolute() => Some(executable),
        Ok(_) => {
            tracing::warn!("offline speech unavailable: server executable path is not absolute");
            None
        }
        Err(error) => {
            tracing::warn!(%error, "could not locate server executable for offline speech");
            None
        }
    };
    #[cfg(target_os = "windows")]
    let offline_stt_mounted = offline_worker.is_some();

    // A fresh platform handle — cheap, and mirrors how the presence / mic-level
    // reporters and the builtin tool registry each construct their own.
    let platform: Arc<dyn aleph_desktop::DesktopPlatform> = {
        #[cfg(target_os = "macos")]
        {
            Arc::new(aleph_desktop_macos::MacOSPlatform::new())
        }
        #[cfg(target_os = "linux")]
        {
            use aleph_desktop_linux::LinuxPlatform;
            Arc::new(match installation {
                Some(installation) => LinuxPlatform::with_offline_stt(installation),
                None => LinuxPlatform::new(),
            })
        }
        #[cfg(target_os = "windows")]
        {
            use aleph_desktop_windows::WindowsPlatform;
            Arc::new(offline_worker.map_or_else(
                WindowsPlatform::new,
                WindowsPlatform::with_offline_stt_worker,
            ))
        }
    };

    let connections = server.connections.clone();
    voice::register_legacy_recording(server.handlers_mut(), platform.clone(), connections);

    // Whole-turn STT. With no configured provider, owner Desktop IPC may use the
    // host's installed recognizer, reading a clip staged under the media root
    // the platform bridge permits.
    #[cfg(not(target_os = "macos"))]
    let offline_speech_root = if offline_stt_mounted {
        match crate::commands::start::resolve_offline_speech_root() {
            Ok(root) => Some(root),
            Err(error) => {
                tracing::warn!(%error, "offline speech unavailable");
                None
            }
        }
    } else {
        None
    };
    let offline = offline_speech_root.map(|root| {
        alephcore::gateway::handlers::voice_turn::OfflineSpeechAdapter::new(platform.clone(), root)
    });
    alephcore::gateway::handlers::voice_turn::register_transcription(
        server.handlers_mut(),
        config.clone(),
        shared_token_mgr,
        offline,
    );
    alephcore::gateway::handlers::voice_turn::register_cancel(server.handlers_mut());
    alephcore::gateway::handlers::voice_turn::register_capture(
        server.handlers_mut(),
        Some(platform.clone()),
    );

    alephcore::gateway::handlers::voice_turn::register_synthesis(
        server.handlers_mut(),
        config.clone(),
        generation_registry.clone(),
    );

    // Registered unconditionally: a boot path that resolves no generation
    // provider must answer the typed `SERVICE_UNAVAILABLE` contract instead of
    // `-32601`, for the same reason the ACP verbs above are.
    match generation_registry {
        Some(gen_reg) => register_handler!(
            server,
            "voice.synthesize",
            voice::handle_synthesize,
            config,
            gen_reg
        ),
        None => {
            let unavailable = |request: JsonRpcRequest| async move {
                JsonRpcResponse::error(
                    request.id,
                    SERVICE_UNAVAILABLE,
                    "voice_synthesize_unavailable".to_owned(),
                )
            };
            server
                .handlers_mut()
                .register("voice.synthesize", unavailable);
        }
    }
}

// ─── register_daemon_handlers ────────────────────────────────────────────────
