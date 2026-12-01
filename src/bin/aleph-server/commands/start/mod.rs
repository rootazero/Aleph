//! Server startup command handler
//!
//! This module contains the main server initialization and startup logic.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::cli::Args;

use aleph_protocol::gateway_probe::DesktopIpcEndpoint;
use alephcore::capability::diagnostic_control::{DiagnosticControl, DiagnosticError};
use alephcore::capability::ownership::OwnershipTree;
use alephcore::capability::projection_host::ProjectionHost;
use alephcore::cli::endpoint::{
    build_endpoint_url, remove_endpoint_if_matches, write_endpoint, IpcEndpoint,
};
use alephcore::executor::BuiltinToolRegistry;
use alephcore::extension::{hooks::fire_global_observer, HookEvent};
use alephcore::gateway::pairing_store::SqlitePairingStore;
use alephcore::gateway::router::AgentRouter;
use alephcore::gateway::server::{GatewayReady, GatewayRunControl};
use alephcore::gateway::session_store::SessionStore;
use alephcore::gateway::{can_create_provider_from_env, create_provider_registry_from_env};
use alephcore::gateway::{GatewayConfig as FullGatewayConfig, GatewayServer};
use alephcore::group_chat::{GroupChatExecutor, GroupChatOrchestrator};
use alephcore::tasks::cron::executor::build_cron_executor_fn;
use alephcore::tasks::cron::service::catchup::run_startup_catchup;
use alephcore::tasks::cron::service::timer::run_timer_loop;
use alephcore::tasks::cron::{CronService, SharedCronService};
use alephcore::tasks::heartbeat::store::HeartbeatStore;
use alephcore::tasks::heartbeat::{HeartbeatService, SharedHeartbeatService};
use alephcore::ProviderRegistry as _; // trait needed for .default_provider()

mod builder;
mod capability_init;
use builder::{
    initialize_channels, initialize_inbound_router, initialize_vault, load_app_config,
    register_agent_handlers, register_agents_handlers, register_artifact_handlers,
    register_browser_viewer_handlers, register_canvas_handlers, register_config_handlers,
    register_core_handlers, register_cron_handlers, register_daemon_handlers,
    register_extensions_handlers, register_extensions_install_handlers, register_fs_handlers,
    register_graph_handlers, register_group_chat_handlers, register_heartbeat_handlers,
    register_identity_handlers, register_mcp_config_handlers, register_mcp_handlers,
    register_memory_handlers, register_oauth_handlers, register_projects_handlers,
    register_session_handlers, register_session_management_handlers, register_teams_handlers,
    register_voice_capability_handlers, register_workspace_handlers, setup_config_watcher,
    start_webchat_server,
};

mod orchestrator_init;
use orchestrator_init::{decline_orchestrator_slots, initialize_orchestrator};

mod helpers;
use helpers::{
    build_http_provider, build_sqlite_session_service, initialize_extension_manager,
    initialize_session_store, initialize_tracing, install_mask_patterns, load_gateway_config,
    print_boot_marker, print_startup_banner, validate_bind_address, ORDERLY_BROWSER_STOP_BUDGET,
};

mod runtime_warmup;
use runtime_warmup::runtime_startup_warmup;

mod bootstrap_factories;
use bootstrap_factories::build_task_delivery_engine;

// ── (subsystem initializer helpers extracted to start/helpers.rs) ────────────

/// The single startup enablement predicate for capability diagnostics:
/// only the exact value `1` enables it (no trimming, no case folding).
fn diagnostics_enabled_from_env(value: Option<&str>) -> bool {
    value == Some("1")
}

fn startup_diagnostics_control(
    host: Arc<ProjectionHost>,
    tree: Arc<OwnershipTree>,
    diagnostics_enabled: bool,
) -> Result<Option<Arc<DiagnosticControl>>, DiagnosticError> {
    if !diagnostics_enabled {
        return Ok(None);
    }

    DiagnosticControl::new(host, tree).map(Arc::new).map(Some)
}

// Canonicalize the existing data directory, not the lazily created media root.
fn resolve_offline_speech_root() -> Result<PathBuf, String> {
    let data_dir = alephcore::utils::paths::get_data_dir().map_err(|error| error.to_string())?;
    std::fs::canonicalize(data_dir)
        .map(|directory| directory.join("_media"))
        .map_err(|error| format!("cannot canonicalize data directory: {error}"))
}

fn announce_gateway_startup(addr: SocketAddr, endpoint_url: &str, config: &FullGatewayConfig) {
    print_startup_banner(addr, config);
    let ws_scheme = if config.gateway.tls.enabled {
        "wss"
    } else {
        "ws"
    };
    println!();
    println!("Aleph Server:");
    println!("  - URL:       {endpoint_url}");
    println!("  - WebSocket: {ws_scheme}://{addr}/ws");
    println!("  - Panel UI:  {endpoint_url}/");
    println!();
}

struct StartedGateway<'a> {
    publication: Option<(&'a Path, IpcEndpoint)>,
}

impl<'a> StartedGateway<'a> {
    async fn observe_readiness(
        ready: tokio::sync::oneshot::Receiver<GatewayReady>,
        data_dir: Option<&'a Path>,
        private_ipc: Option<DesktopIpcEndpoint>,
        config: &FullGatewayConfig,
        announce: impl FnOnce(SocketAddr, &str),
        observe: impl AsyncFnOnce(HookEvent, Vec<(&'static str, String)>),
    ) -> Option<Self> {
        let ready = ready.await.ok()?;
        let addr = ready.addr();
        let endpoint_url = build_endpoint_url(addr, config.gateway.tls.enabled);
        let endpoint = data_dir.map(|dir| {
            let mut endpoint = IpcEndpoint::current(&endpoint_url);
            endpoint.desktop_ipc = private_ipc;
            (dir, endpoint)
        });
        let publication = ready.publish(|| {
            announce(addr, &endpoint_url);
            endpoint
                .map(|(dir, endpoint)| write_endpoint(dir, &endpoint).map(|()| (dir, endpoint)))
                .transpose()
        })?;
        let publication = publication.unwrap_or_else(|error| {
            tracing::warn!(%error, "failed to write IPC endpoint discovery file");
            None
        });
        observe(
            HookEvent::GatewayStart,
            vec![
                ("GATEWAY_VERSION", env!("ALEPH_VERSION").to_string()),
                ("GATEWAY_BIND", addr.ip().to_string()),
                ("GATEWAY_PORT", addr.port().to_string()),
                ("GATEWAY_PID", std::process::id().to_string()),
            ],
        )
        .await;
        Some(Self { publication })
    }

    async fn observe_stop(self, observe: impl AsyncFnOnce(HookEvent, Vec<(&'static str, String)>)) {
        if let Some((dir, published)) = self.publication {
            // The CLI holds the singleton lock through publication and teardown.
            if let Err(error) = remove_endpoint_if_matches(dir, &published) {
                tracing::warn!(
                    %error,
                    path = %dir.display(),
                    "failed to clean up IPC endpoint discovery file"
                );
            }
        }
        observe(
            HookEvent::GatewayStop,
            vec![
                ("GATEWAY_VERSION", env!("ALEPH_VERSION").to_string()),
                ("GATEWAY_PID", std::process::id().to_string()),
            ],
        )
        .await;
    }
}

// NOTE: `start_server` below is a single ~2270-line monolithic bootstrap
// sequence. Its hundreds of locals (shared mutable handles, config, server,
// monitors) are threaded through sequential phases and consumed at the tail,
// so the body cannot be split into helper fns without changing data flow.
// Per the module-split method, a giant fn that can't be cleanly carved stays
// whole. The only behavior-preserving mechanical extractions are the two
// self-contained free fns now in `start/bootstrap_factories.rs`.

/// Start the gateway server
pub async fn start_server(args: &Args) -> Result<(), Box<dyn std::error::Error>> {
    start_server_with(
        args,
        #[cfg(all(test, windows))]
        None,
    )
    .await
}

async fn start_server_with(
    args: &Args,
    #[cfg(all(test, windows))] overflow_control: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut startup_resources = builder::StartupResources::new();
    let result = start_server_body(
        args,
        &mut startup_resources,
        #[cfg(all(test, windows))]
        overflow_control,
    )
    .await;
    startup_resources.finish(result).await
}

async fn start_server_body(
    args: &Args,
    startup_resources: &mut builder::StartupResources,
    #[cfg(all(test, windows))] overflow_control: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    use alephcore::gateway::server::GatewayConfig as ServerConfig;

    #[cfg(unix)]
    let private_ipc_dir = args
        .desktop_ipc_auto
        .then(|| {
            use std::os::unix::fs::PermissionsExt;
            tempfile::Builder::new()
                .prefix("aleph-ipc-")
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir()
        })
        .transpose()?;

    // Mark process boot as early as possible so shutdown-forensics +
    // memory-monitor see a meaningful uptime reading.
    alephcore::gateway::shutdown_forensics::mark_boot();

    // Singleton lock is held by `main()` for the entire process lifetime.
    // See Spec C Task 5 — `alephcore::utils::instance_lock::try_acquire`
    // is invoked before tracing/config init so vault writes are serialized
    // across the whole process tree.

    // Ensure ~/.aleph/ directory structure exists
    match alephcore::utils::paths::get_config_dir() {
        Ok(config_dir) => {
            if let Err(e) = tokio::fs::create_dir_all(&config_dir).await {
                return Err(format!(
                    "Error: cannot create config directory {}: {}",
                    config_dir.display(),
                    e
                )
                .into());
            }
            // Deploy config guide files for LLM self-management
            if let Err(e) = alephcore::deploy_guides(&config_dir) {
                tracing::warn!("Failed to deploy config guides: {}", e);
            }
        }
        Err(e) => {
            return Err(format!("Error: cannot resolve config directory: {e}").into());
        }
    }

    // Migrate legacy database files from ~/.aleph/*.db to ~/.aleph/data/*.db
    alephcore::utils::paths::migrate_legacy_db_files();

    // Restore the scratchpad session→plan bindings from disk (mirrors
    // openclaw's reloadTaskRegistryFromStore): a multi-step task whose plan
    // is unfinished keeps its goal-loop continuation across this restart.
    // Best-effort — a missing/corrupt store just leaves the table empty.
    if let Ok(bindings_path) = alephcore::utils::paths::get_scratchpad_bindings_path() {
        alephcore::builtin_tools::scratchpad_registry::init_persistence(bindings_path);
    }

    // Daemonization is handled in main() before tokio starts (fork safety).

    initialize_tracing(args);

    // Emit the boot boundary marker to the raw stdout stream immediately, before
    // config load / bind validation, so even a boot that fails downstream still
    // leaves an unambiguous start line in a redirected `server.log`. Unlike the
    // startup banner below, this is NOT gated on `!args.daemon` — daemon mode is
    // exactly where `server.log` otherwise has no boot boundary at all.
    print_boot_marker();

    // Phase 4: read ALEPH_HARNESS_V2 for discoverability. Production code path
    // still routes through AgentLoop; the v2 Harness is exercised only by
    // integration tests (`tests/harness_run_e2e.rs`) until Phase 5 adds the
    // orchestration bridge to translate user input + streaming callbacks into
    // session events.
    //
    // NOTE: this block must stay AFTER `initialize_tracing(args)` — otherwise
    // the warn writes to a no-op subscriber and never lands (see E2E report
    // 2026-04-19 Bug #1).
    let harness_v2_opt_in = std::env::var("ALEPH_HARNESS_V2")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    if harness_v2_opt_in {
        tracing::warn!(
            "ALEPH_HARNESS_V2=1 is set but the production driver swap lands in \
             Phase 5 — the v2 Harness is currently integration-test-only. No \
             runtime behavior change in this release."
        );
    }

    tokio::spawn(runtime_startup_warmup());

    let (full_config, final_bind, final_port, final_max_connections) = load_gateway_config(args)?;
    // Probe the address the server will ACTUALLY bind (config host/port after
    // CLI overrides), not the hardcoded 127.0.0.1:18790 defaults. Otherwise a
    // config-file `[gateway] host`/`port` override with no matching CLI flag is
    // validated against the wrong address, so the pre-flight probe misses the
    // real collision (or refuses to start over an irrelevant one).
    validate_bind_address(&final_bind, final_port, args.force).await?;

    let addr = {
        let ip: std::net::IpAddr = final_bind
            .parse()
            .map_err(|e| format!("Invalid bind address '{final_bind}': {e}"))?;
        SocketAddr::new(ip, final_port)
    };

    alephcore::pii::PiiEngine::init(full_config.privacy.clone());
    let start_time = std::time::Instant::now();

    let server_config = ServerConfig {
        max_connections: final_max_connections,
        max_connections_per_ip: full_config.gateway.max_connections_per_ip,
        timeout_secs: 300,
        ping_interval_secs: full_config.gateway.ping_interval_secs,
        idle_timeout_secs: full_config.gateway.idle_timeout_secs,
        lane: full_config.gateway.lane.clone(),
        // `[gateway.rate_limit]` — restart-only, like every other key here:
        // this is the only moment the section is read.
        rate_limit: full_config.gateway.rate_limit.clone().into(),
        require_idempotency_key: full_config.gateway.require_idempotency_key,
        allowed_origins: full_config.gateway.allowed_origins.clone(),
        allow_any_origin: full_config.gateway.allow_any_origin,
        trusted_proxy_enabled: full_config.gateway.trusted_proxy.enabled,
        trusted_proxy_ips: full_config.gateway.trusted_proxy.trusted_ips.clone(),
        allow_insecure_remote: full_config.gateway.allow_insecure_remote,
        tls_enabled: full_config.gateway.tls.enabled,
        tls_cert_path: full_config.gateway.tls.cert_path.clone(),
        tls_key_path: full_config.gateway.tls.key_path.clone(),
        tls_san: full_config.gateway.tls.san.clone(),
        panel_web_dir: full_config.gateway.panel_web_dir.clone(),
        panel_web_preview_bookmarks: full_config.gateway.panel_web_preview_bookmarks,
        panel_web_root: full_config.gateway.panel_web_root,
    };
    let mut server = GatewayServer::with_config(addr, server_config);

    // Load app config early so we can pick the session store backend
    let mut loaded_app_config = load_app_config()?;

    // Seed the process-wide redaction set before anything can produce output.
    // Same shape as `PiiEngine::init` above; it lives here rather than beside
    // it only because `[security]` is on the app config, not the gateway one.
    install_mask_patterns(&loaded_app_config);

    // Bind the shared macOS bridge before the builtin tools construct a platform.
    #[cfg(target_os = "macos")]
    let offline_speech_root = match resolve_offline_speech_root() {
        Ok(root) if aleph_desktop_macos::configure_offline_speech_root(&root) => Some(root),
        Ok(_) => {
            tracing::warn!("offline speech unavailable: shared bridge root not configured");
            None
        }
        Err(error) => {
            tracing::warn!(%error, "offline speech unavailable");
            None
        }
    };

    // Install the process-wide `[policies.spend]` handle. UNCONDITIONAL —
    // including on a box with no ceiling configured (`enabled() == false`).
    // `spend::update_policy` (the live-apply path) returns `false`, and the
    // live-apply verdict honestly downgrades to `Restart`, when no handle
    // has been installed yet — so skipping this on an unconfigured box would
    // mean an operator could turn a ceiling OFF live but never turn one ON
    // live, only the direction that matters less. `install_policy` is
    // idempotent (a second call is a no-op), so this is safe to call exactly
    // once here regardless of what `[policies.spend]` says.
    alephcore::spend::install_policy(loaded_app_config.policies.spend.clone());

    // Plugins are now installed via marketplace: `aleph plugin marketplace update && aleph plugin install <name>`

    let ownership_tree = Arc::new(OwnershipTree::new());
    startup_resources.install_ownership_tree(ownership_tree.clone());
    let aleph_home = alephcore::utils::paths::get_config_dir().map_err(|e| {
        format!("Error: Failed to resolve config directory for metadata database: {e}")
    })?;
    let memory_runtime = alephcore::memory::runtime::MemoryRuntime::new(
        alephcore::memory::runtime::MemoryRuntimeConfig {
            metadata_path: aleph_home.join("metadata.db"),
            note_memory_dir: aleph_home.join("memory").join("note"),
            // The hybrid fusion knobs the operator configured reach the live
            // store here; before this the config parsed and was never read.
            retrieval_tuning: alephcore::memory::store::sqlite::RetrievalTuning {
                rrf_k: loaded_app_config.memory.rrf_k,
                bm25_bonus_weight: loaded_app_config.memory.bm25_bonus_weight,
            },
        },
        ownership_tree.clone(),
    );
    startup_resources.install_memory(memory_runtime.clone());
    initialize_extension_manager(
        args.daemon,
        args.bundled_content_only,
        Arc::clone(&ownership_tree),
    )
    .await?;

    // Shared MCP-target ToolHandlerRegistry. The Phase 2 facade chain
    // (`build_tool_service`, `PermissionLayer`, `TimeoutLayer`, etc.) was
    // deleted in 2026-05-20 — gateway always overrides the harness's
    // `tool_service` slot with a per-request `ScopedToolService`, so the
    // chain was unreachable. The registry is live on both sides today:
    // the MCP tool bridge below WRITES it as external servers advertise /
    // drop tools, and `run_loop` READS its snapshot per request (via
    // `set_mcp_tool_registry` just below) so every connected server's
    // tools, minus plugin servers invisible to the run (face ⑤,
    // `join_mcp_tools`), join the agent's LoopToolRegistry and become
    // LLM-callable.
    let tool_registry_phase2 = Arc::new(alephcore::tools::ToolHandlerRegistry::new());

    // Consumer-side install: hand the registry to the execution engine's
    // per-request tool-surface builder. Without this the bridge registry
    // is write-only and external MCP tools never reach the LLM.
    alephcore::gateway::execution_engine::set_mcp_tool_registry(tool_registry_phase2.clone());

    // Markdown-skill owner install: hand the same registry to the single
    // writer for SKILL.md-loaded tools so the per-request tool-surface
    // builder can resolve them through the same `ToolHandlerRegistry` as
    // MCP-bridged tools. Must follow `set_mcp_tool_registry` so the
    // owner is configured against the live registry, not a separate one.
    alephcore::tools::markdown_skill::set_markdown_skill_registry(tool_registry_phase2.clone());

    // Read the startup-only switch exactly once before mounting. The
    // ownership tree is the single runtime owner authority shared by the
    // facade and host; no request-local or second registry is created.
    let diagnostics_enabled = diagnostics_enabled_from_env(
        std::env::var("ALEPH_CAPABILITY_DIAGNOSTICS")
            .ok()
            .as_deref(),
    );
    let capability_policy =
        capability_init::build_capability_policy(&loaded_app_config, Arc::clone(&ownership_tree))
            .map_err(|error| format!("failed to compile startup capability policy: {error}"))?;
    let special_registry = alephcore::capability::special::CapabilityHandlerRegistry::new();
    let capability_events = capability_init::build_capability_events();
    let capability_event_bridge = capability_init::start_capability_event_bridge(
        &capability_events,
        server.event_bus().clone(),
    );
    startup_resources.install_capability_events(
        capability_policy.clone(),
        capability_events.clone(),
        capability_event_bridge,
    );
    let projection_host = ProjectionHost::mount_with_runtime_and_events(
        (*tool_registry_phase2).clone(),
        Arc::clone(&ownership_tree),
        memory_runtime.clone(),
        special_registry,
        Arc::clone(&capability_policy),
        capability_events,
        diagnostics_enabled,
    );
    startup_resources.install_projection_host(projection_host.clone());
    alephcore::capability::projection_host::set_projection_host(Arc::clone(&projection_host));
    if !projection_host.wait_until_ready().await {
        return Err("projection host closed before startup readiness".into());
    }

    let diagnostics_control = startup_diagnostics_control(
        Arc::clone(&projection_host),
        Arc::clone(&ownership_tree),
        diagnostics_enabled,
    )
    .map_err(|error| format!("failed to install capability diagnostics: {error:?}"))?;

    // StartupResources retains the host across every fallible startup step.

    // First production consumer of `ToolHandlerRegistry::subscribe`.  Logs every
    // MCP-driven register/unregister so operators can see exactly when
    // remote tools enter or leave the LLM's surface. The channel has a
    // 256-slot ring buffer; slow logger backlog is dropped (Lagged), not
    // backpressured onto publishers.
    {
        let mut rx = tool_registry_phase2.subscribe();
        tokio::spawn(async move {
            use alephcore::tools::registry::RegistryChange;
            loop {
                match rx.recv().await {
                    Ok(RegistryChange::Registered {
                        name,
                        revision,
                        source,
                    }) => {
                        tracing::info!(tool = %name, revision, source = ?source, "tool_registry: registered");
                    }
                    Ok(RegistryChange::Replaced {
                        name,
                        revision,
                        source,
                    }) => {
                        tracing::info!(tool = %name, revision, source = ?source, "tool_registry: replaced");
                    }
                    Ok(RegistryChange::Unregistered {
                        name,
                        revision,
                        source,
                    }) => {
                        tracing::info!(tool = %name, revision, source = ?source, "tool_registry: unregistered");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(
                            skipped = n,
                            "tool_registry: subscriber lagged — events dropped"
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    // MCP: build the manager actor here so dependent handlers can resolve
    // `mcp_handle` below, but defer `actor.run()` until after the vault is
    // initialized so a secret resolver can be injected before any persisted
    // `{{secret:..}}`-bearing server auto-starts. The tool bridge is spawned
    // later — after `agent_result` materialises — so it can carry the tool
    // catalog's `ToolHealthCache` handle for `McpServerProbe` registration.
    // Warn-only on failure — a missing or malformed MCP config must never
    // abort boot.
    let (mcp_handle, mcp_actor_pending): (
        Option<alephcore::mcp::McpManagerHandle>,
        Option<alephcore::mcp::McpManagerActor>,
    ) = match alephcore::mcp::McpManagerActor::new(None).await {
        Ok((actor, handle)) => (Some(handle), Some(actor)),
        Err(e) => {
            tracing::warn!(
                error = %e,
                "MCP Manager failed to start — external MCP servers unavailable this run"
            );
            (None, None)
        }
    };

    // Phase 3 Task 7: compose the shared `Arc<dyn Sandbox>` once at boot.
    //
    // Exec-class tools will consume this sandbox through their constructors
    // in Task 8; today we keep it on `AppContext` so all downstream wiring
    // references a single instance. Boot never aborts if `enabled = false`
    // — tests / CI override via config and get a NoopSandbox that refuses
    // execution with a structured error.
    // exec-approval closed-loop shared instance: boot constructs one
    // ExecApprovalManager shared by (a) ChannelApprovalBridgeAdapter
    // (ApprovalGate requester), (b) exec.approval.* RPC handlers, and
    // (c) the router callback sink. The channel adapter is injected via
    // set_requester after channels are ready (post initialize_channels).
    let exec_approval_manager = Arc::new(alephcore::exec::ExecApprovalManager::new());
    // Cluster ③: share the canonical approval manager with the gateway so
    // node-initiated `node.approval.request` frames drive `run_node_approval`.
    server.exec_approval_manager = Some(exec_approval_manager.clone());

    // Build a single ApprovalGate shared between the Sandbox capability
    // escalation path and the `ScopedToolService` `requires_confirmation`
    // confirm path (HITL P3). Constructed with no requester because the
    // `ChannelRegistry` it needs is built later in
    // `builder/subsystems.rs::initialize_channels`. Once channels are up,
    // the HITL wiring just after `initialize_channels` calls `set_requester`
    // to install the `ChannelApprovalBridgeAdapter`. Until then
    // `request_approval_for_tool` denies — never a silent auto-approve.
    let approval_gate = {
        use alephcore::sandbox::exec_approval::gate::ApprovalGate;
        Arc::new(ApprovalGate::new(None))
    };

    let sandbox: Arc<dyn alephcore::sandbox::Sandbox> = {
        use alephcore::sandbox::rate_limit::SandboxRateLimitConfig;
        use alephcore::sandbox::{build_sandbox, create_platform_driver_from_config};

        let os_driver = create_platform_driver_from_config(&loaded_app_config.sandbox);
        build_sandbox(
            &loaded_app_config.sandbox,
            os_driver,
            approval_gate.clone(),
            SandboxRateLimitConfig::from(loaded_app_config.sandbox.rate_limit.clone()),
            &loaded_app_config.security,
        )
    };
    if !args.daemon {
        if loaded_app_config.sandbox.enabled {
            println!(
                "Sandbox: WorkspaceSandbox rooted at {}",
                loaded_app_config.sandbox.workspace_root.display()
            );
        } else {
            println!("Sandbox: disabled (NoopSandbox) — exec-class tools will refuse execution");
        }
    }

    // Log desktop capability mode
    if !args.daemon {
        println!("Desktop capabilities: in-process (native)");
    }

    // Raw memories and the session projector share one Markdown store/metadata connection.
    // A missing raw store is a startup error, never a silent fallback to SQLite.
    let markdown_session_store = Arc::new(
        alephcore::memory::store::markdown::MarkdownSessionStore::new(&aleph_home)
            .await
            .map_err(|e| format!("Error: Failed to initialize Markdown session store: {e}"))?,
    );
    let raw_store: Arc<dyn alephcore::memory::store::raw_memory::RawMemoryStore> =
        markdown_session_store.clone();

    let event_bus = server.event_bus().clone();
    #[cfg(all(test, windows))]
    if let Some(control) = overflow_control {
        panel_overflow_fixture::watch(&event_bus, control);
    }

    // Shared sink that bumps the `config` state-version + broadcasts a
    // `tools.changed` topic event whenever the tool catalog mutates. Boot
    // wires the extension hot-reload watcher and the MCP tool bridge into
    // it so panel/web clients see catalog changes via push instead of
    // re-polling `tools.catalog` on a timer.
    let tools_changed_sink = Arc::new(alephcore::gateway::ToolsChangedSink::new(
        server.state_versions.clone(),
        event_bus.clone(),
    ));

    let (session_store, sqlite_sm) = initialize_session_store(
        args.daemon,
        &loaded_app_config.general.session_store_backend,
        event_bus.clone(),
        Some(raw_store.clone()),
    )
    .await?;

    // Capture the epoch registrar from the SQLite SessionManager before it is
    // consumed into `session_store` below. `SessionManager` implements both
    // `SessionStore` and `SessionEpochRegistrar`; saving it here lets the
    // orchestrator enable compaction-driven session-split in the SQLite path.
    // `None` in file-backend deployments — there the `SplitSession` directive
    // degrades to compact-to-fit on the parent
    // (`context/compact/directive.rs`, the `(compactor, registrar)` match),
    // and the boot heal counts `epoch_heal_skipped` instead of registering.
    let epoch_registrar_for_orchestrator: Option<
        std::sync::Arc<dyn alephcore::session::epoch_registrar::SessionEpochRegistrar>,
    > = sqlite_sm
        .as_ref()
        .map(|sm| std::sync::Arc::new(sm.clone()) as _);
    // The same registrar, for the boot-scan wiring site below: the split
    // writes its epoch AFTER its log batches, and `ProjectionReconciler`
    // heals the crash window in between (`heal_split_epochs`). Cloned here
    // because the orchestrator consumes the original.
    let epoch_registrar_for_reconcile = epoch_registrar_for_orchestrator.clone();
    // Build the final session_store first so MessageProjector writes to the
    // same Arc<dyn SessionStore> that Panel reads from.
    //
    // Spec 1 G3-A: inject raw-memory writer into SessionManager so the
    // disconnect hook captures session-end events (Task 8).
    // Only applicable for the SQLite backend; file backend skips this step.
    //
    // SSOT: messages are materialized from session_events by MessageProjector; the legacy dual-write shim has been removed.
    let session_store: Arc<dyn SessionStore> = if let Some(sm) = sqlite_sm {
        let sm = sm
            .with_raw_memory_writer(raw_store.clone())
            .with_memory_runtime(&memory_runtime)
            .with_event_bus(event_bus.clone());
        Arc::new(sm)
    } else {
        session_store
    };
    // Give `select_model`'s pin a place to survive a restart. Installed here,
    // at the one point the final `session_store` exists, because the map that
    // holds pins lives in `providers` and must not depend on the gateway: it
    // publishes a sink trait, this fills it in. Wiring durability to one of the
    // tool's three construction sites instead would have left the other two
    // writing to memory only, each with its own green unit test.
    alephcore::gateway::session_model_pin::StoreBackedPinSink::install(session_store.clone());

    // Keep a clone reachable at the boot-scan wiring site below for the
    // ProjectionReconciler; `session_store` itself is moved into downstream
    // subsystems below.
    let session_store_for_reconcile = session_store.clone();
    // Phase 5 Task 9: build the SessionService unconditionally so the
    // Orchestrator (`initialize_orchestrator` below) gets wired even when
    // the chosen SessionStore backend is `file`. The `session_events`
    // SQLite log lives in a separate DB from the main SessionStore; there
    // is no reason to couple them. (Prior code gated the build behind
    // `sqlite_sm`, which left `file` deployments without an Orchestrator.)
    //
    // Phase 5 Task 5: Wire MessageProjector as the observer so every
    // session_events append materialises into the `messages` table.
    // The bus makes this drain the producer of the live peer echo
    // (`GatewayEventFrame::SessionUserMessage`): a room member's message
    // reaches the other members the moment it becomes a transcript row,
    // instead of only when the turn it started finishes.
    let message_projector = alephcore::gateway::session_projector::MessageProjector::new(
        session_store.clone(),
        Some(event_bus.clone()),
    );
    // Published so the `core/projection-holes` doctor check can reach the
    // write path from the two registries that build it — neither of which has
    // ever held a session store. Without it that check reports UNKNOWN.
    alephcore::gateway::session_projector::set_global_message_projector(message_projector.clone());

    let markdown_projector = Arc::new(
        alephcore::session::markdown_projector::MarkdownProjector::new(
            markdown_session_store.clone(),
        ),
    );
    tracing::info!("Markdown session projector initialized successfully");

    // Both projections observe the same event stream; raw storage reuses the Markdown Arc.
    let projector: Arc<dyn alephcore::session::observer::SessionEventObserver> = Arc::new(
        alephcore::session::composite_observer::CompositeObserver::new(vec![
            message_projector.clone()
                as Arc<dyn alephcore::session::observer::SessionEventObserver>,
            markdown_projector as Arc<dyn alephcore::session::observer::SessionEventObserver>,
        ]),
    );

    let session_service_and_store = build_sqlite_session_service(
        &alephcore::gateway::SessionManagerConfig::default().db_path,
        Some(projector),
        raw_store.clone(),
    );
    let session_service_for_orchestrator = session_service_and_store
        .as_ref()
        .map(|(svc, _store)| svc.clone());
    let session_event_store_for_resume = session_service_and_store
        .as_ref()
        .map(|(_svc, store)| store.clone());
    // Install the session event store process-wide so the `recall_events`
    // builtin tool can BM25-search this session's event log to restore
    // continuity after compaction evicts old turns from the context window.
    if let Some(store) = session_event_store_for_resume.clone() {
        alephcore::session::store::set_global_session_event_store(store);
    } else {
        alephcore::session::store::decline_global_session_event_store(
            "the session_events SQLite service could not be built: opening or \
             migrating `<data_dir>/sessions.db` failed \
             (`build_sqlite_session_service` logs which of the two). \
             `recall_events` search and boot-time resume are unavailable.",
        );
    }
    // Install the session service process-wide so edge-path callers (simple
    // execution engine, openai-compat completions) can emit events through
    // the actor pipeline and thus through the MessageProjector.
    if let Some(svc) = session_service_for_orchestrator.clone() {
        alephcore::session::service::set_global_session_service(svc);
    } else {
        alephcore::session::service::decline_global_session_service(
            "the session_events SQLite service could not be built, so there is \
             no actor pipeline to publish: opening or migrating \
             `<data_dir>/sessions.db` failed \
             (`build_sqlite_session_service` logs which of the two). Every \
             reader takes its own `None` arm — the edge paths warn and drop \
             what they would have journaled; nothing writes the transcript in \
             the log's place.",
        );
    }

    // Install the per-session prompt-size registry so the harness bridge can
    // publish each turn's measured prompt layout and `context.breakdown` can
    // serve it. Unconditional and infallible — there is nothing to decline
    // over, and a process that dies before this line leaves the slot's third
    // state ("boot never got here") saying exactly that.
    alephcore::thinker::prompt_size_registry::set_global_prompt_size_registry(Arc::new(
        alephcore::thinker::prompt_size_registry::PromptSizeRegistry::default(),
    ));

    // Security store + vault construction (early — vault needed for API key
    // resolution).
    let auth_bundle = initialize_vault(
        final_port,
        server.node_registry.clone(),
        server.event_bus().clone(),
    )?;

    // Install the durable per-principal spend ledger on the same
    // `SecurityStore` every other durable consumer shares — see
    // `SqliteSpendLedger`'s module doc for why it does not open a second
    // connection. Before anything that can admit a run (the gateway's own
    // handler registration happens below), so no request or LLM call ever
    // sees the process fall back to `spend::InMemorySpendLedger`, whose
    // rows do not survive a restart.
    alephcore::spend::install_ledger(Arc::new(alephcore::spend::sqlite::SqliteSpendLedger::new(
        auth_bundle.security_store.clone(),
    )));

    // The users table the fire-time authority resolver
    // (`scope::authority::resolve`) re-reads at every background trigger —
    // the SAME `SecurityStore` Arc as above, so a deactivation or demotion
    // written by `users.update` is what the next cron / heartbeat fire
    // sees. Unconditional: `initialize_vault` always yields a store (on
    // disk, else in memory), so this slot has no decline arm. Missing it is
    // `FailsOpen` — every fire would resolve `Legacy`. The in-memory fallback
    // is installed DEGRADED: it holds only the owner, so a member's missing
    // row there must read as unknown, not gone (final review I3).
    match auth_bundle.security_store_fallback.clone() {
        None => alephcore::gateway::security::store::install_users_store(
            auth_bundle.security_store.clone(),
        ),
        Some(reason) => alephcore::gateway::security::store::install_degraded_users_store(
            auth_bundle.security_store.clone(),
            reason,
        ),
    }

    // Bound the ledger's growth now that a real ledger exists to bound:
    // drop spend rows older than `spend::period::RETENTION_PERIODS` past
    // periods, computed by walking calendar boundaries backward rather than
    // `now - N * <fixed duration>` — see `spend::period`'s module doc for
    // why a month or a DST day breaks fixed-duration arithmetic.
    {
        let spend_now_ms = chrono::Utc::now().timestamp_millis();
        let spend_cutoff_ms = alephcore::spend::period::retention_cutoff_ms(
            spend_now_ms,
            loaded_app_config.policies.spend.period,
            alephcore::spend::period::RETENTION_PERIODS,
        );
        match alephcore::spend::global_ledger().sweep_before(spend_cutoff_ms) {
            Ok(swept) => {
                tracing::info!(
                    swept,
                    cutoff_ms = spend_cutoff_ms,
                    "spend ledger: retention sweep complete"
                );
            }
            Err(error) => {
                tracing::warn!(%error, "spend ledger: retention sweep failed");
            }
        }
    }

    register_core_handlers(
        &mut server,
        &auth_bundle.auth_ctx,
        alephcore::gateway::handlers::auth::TransportPolicy {
            ping_interval_secs: full_config.gateway.ping_interval_secs,
            idle_timeout_secs: full_config.gateway.idle_timeout_secs,
        },
    );

    // Publish the vault handle (also installs the process-global used by
    // vault consumers outside the request path).
    server.set_shared_token_manager(auth_bundle.auth_ctx.shared_token_mgr.clone());

    // Device-token manager for bootstrap-ticket / per-device-token auth.
    // Wired early so the `connect` handshake and `gateway.ticket.create` can
    // use it as soon as handlers are installed.
    let device_token_mgr = Arc::new(alephcore::gateway::security::DeviceTokenManager::new(
        auth_bundle.security_store.clone(),
    ));
    server.set_device_token_manager(device_token_mgr.clone());

    // Now spawn the deferred MCP manager, injecting a vault-backed secret
    // resolver so `{{secret:NAME}}` env references resolve per-server into the
    // child process only (never the daemon's own env).
    let mcp_task = mcp_actor_pending.map(|actor| {
        let resolver = std::sync::Arc::new(alephcore::secrets::VaultSecretResolver::new(
            auth_bundle.auth_ctx.shared_token_mgr.clone(),
        ));
        // `with_sampling_bridge` must be applied before `run()`: each server's
        // handshake declares the `sampling` capability from whether a callback
        // is registered, so installing it afterwards would tell every
        // auto-started server that this host cannot service
        // `sampling/createMessage`. The provider behind it is resolved lazily
        // (registered later, in agent_init).
        let task = tokio::spawn(
            actor
                .with_secret_resolver(resolver)
                .with_sampling_bridge()
                .run(),
        );
        if !args.daemon {
            println!("MCP Manager spawned");
        }
        task
    });

    // Gateway-token RPCs: read the shared token (display / QR) and rotate it
    // (revoke all authorized remotes). Authorized-only — the WS login wall
    // refuses every non-`connect` method to an unauthorized caller. Both
    // resolve the token via `SharedTokenManager::global()` (installed above).
    server
        .handlers_mut()
        .register("gateway.token.current", |req| async move {
            alephcore::gateway::handlers::gateway_token::handle_token_current(req).await
        });
    {
        let rotate_bus = event_bus.clone();
        let rotate_devices = device_token_mgr.clone();
        let rotate_connections = server.connections.clone();
        server
            .handlers_mut()
            .register("gateway.token.rotate", move |req| {
                let bus = rotate_bus.clone();
                let devices = rotate_devices.clone();
                let conns = rotate_connections.clone();
                let kick_bus = bus.clone();
                async move {
                    let resp = alephcore::gateway::handlers::gateway_token::handle_token_rotate(
                        req,
                        Some(devices),
                        conns,
                        kick_bus,
                    )
                    .await;
                    // Only broadcast when rotation succeeded — don't kick sessions on failure.
                    if resp.error.is_none() {
                        let _ = bus.publish_frame(
                            &alephcore::gateway::events::GatewayEventFrame::TokenRotated,
                        );
                    }
                    resp
                }
            });
    }

    // Bootstrap ticket RPC: generate a short-lived, single-use ticket that a
    // remote Panel can exchange for a per-device token. Authorized-only.
    {
        let mgr = device_token_mgr.clone();
        // Bind address + port + scheme decide which URLs the QR may honestly
        // advertise. Snapshotted here (config is immutable for the process); the
        // interface IPs behind them are re-discovered per call.
        let bind_host = full_config.gateway.host.clone();
        let bind_port = full_config.gateway.port;
        let tls_enabled = full_config.gateway.tls.enabled;
        server
            .handlers_mut()
            .register("gateway.ticket.create", move |req| {
                let mgr = mgr.clone();
                let bind_host = bind_host.clone();
                async move {
                    let ctx = Arc::new(
                        alephcore::gateway::handlers::gateway_ticket::TicketHandlerContext {
                            device_token_mgr: mgr,
                            bind_host,
                            port: bind_port,
                            tls_enabled,
                        },
                    );
                    alephcore::gateway::handlers::gateway_ticket::handle_ticket_create(req, ctx)
                        .await
                }
            });
    }

    // The other two thirds of a bootstrap ticket's lifecycle: enumerate the
    // outstanding ones and cancel one by its non-secret id. Authorized-only via
    // the `gateway.` admin prefix, same as `ticket.create`. Neither needs the
    // bind host — no URL is built — so they take the manager directly rather
    // than a context with three fields they would never read.
    {
        let list_mgr = device_token_mgr.clone();
        server
            .handlers_mut()
            .register("gateway.ticket.list", move |req| {
                let mgr = list_mgr.clone();
                async move {
                    alephcore::gateway::handlers::gateway_ticket::handle_ticket_list(req, mgr).await
                }
            });
        let revoke_mgr = device_token_mgr.clone();
        server
            .handlers_mut()
            .register("gateway.ticket.revoke", move |req| {
                let mgr = revoke_mgr.clone();
                async move {
                    alephcore::gateway::handlers::gateway_ticket::handle_ticket_revoke(req, mgr)
                        .await
                }
            });
    }

    // Paired-device management RPCs: list / revoke remote Panel devices paired
    // via the bootstrap-ticket flow. Authorized-only (login wall). Scope-guarded
    // to `device_type = "panel"` so they never touch cluster nodes.
    //
    // Both handlers now own the full revoke+kick pipeline internally (see
    // `revoke_device_and_kick` in `gateway_devices.rs`), so this registration
    // only has to build the context; the connection map and event bus are
    // just two more fields on it, alongside the same store `users.update`'s
    // deactivation path is wired with below.
    {
        let list_mgr = device_token_mgr.clone();
        let list_presence = server.presence.clone();
        let list_conns = server.connections.clone();
        let list_bus = event_bus.clone();
        server
            .handlers_mut()
            .register("gateway.devices.list", move |req| {
                let ctx = Arc::new(
                    alephcore::gateway::handlers::gateway_devices::DevicesHandlerContext {
                        device_token_mgr: list_mgr.clone(),
                        presence: list_presence.clone(),
                        connections: list_conns.clone(),
                        event_bus: list_bus.clone(),
                    },
                );
                async move {
                    alephcore::gateway::handlers::gateway_devices::handle_devices_list(req, ctx)
                        .await
                }
            });
    }
    {
        let revoke_mgr = device_token_mgr.clone();
        let revoke_bus = event_bus.clone();
        let revoke_conns = server.connections.clone();
        let revoke_presence = server.presence.clone();
        server
            .handlers_mut()
            .register("gateway.devices.revoke", move |req| {
                let ctx = Arc::new(
                    alephcore::gateway::handlers::gateway_devices::DevicesHandlerContext {
                        device_token_mgr: revoke_mgr.clone(),
                        presence: revoke_presence.clone(),
                        connections: revoke_conns.clone(),
                        event_bus: revoke_bus.clone(),
                    },
                );
                async move {
                    alephcore::gateway::handlers::gateway_devices::handle_devices_revoke(req, ctx)
                        .await
                }
            });
    }
    // Channel pairing store — one Arc shared by `users.update`'s deactivation
    // path (just below), the `channel.pairing.*` RPC handlers and the
    // `InboundMessageRouter` (both far below). It is constructed here rather
    // than at its first RPC registration because deactivation has to be able
    // to withdraw a channel credential, and a second store instance would
    // withdraw it from a database nobody reads.
    let channel_pairing_store: Arc<dyn alephcore::gateway::pairing_store::PairingStore> = {
        let pairing_store_path = alephcore::utils::paths::get_pairing_db_path()
            .map_err(|e| format!("Failed to resolve pairing store path: {e}"))?;
        let store = SqlitePairingStore::new(&pairing_store_path).map_err(|e| {
            format!(
                "Failed to create pairing store at {}: {e}",
                pairing_store_path.display()
            )
        })?;
        Arc::new(store)
    };

    // User (principal) management RPCs: me / list / create / update. Admin
    // gate (create/update) is enforced upstream in `method_admin.rs`; me/list
    // are member carve-outs. Store is the SAME `SecurityStore` Arc used for
    // connect auth (`auth_bundle.security_store`) — one source of truth for
    // who exists, not a second copy. `users.update`'s deactivation path
    // reuses the exact same connection map / event bus as
    // `gateway.devices.revoke` above, so a deactivated user's devices are
    // kicked through the identical pipeline.
    {
        let users_store = auth_bundle.security_store.clone();
        let users_kick = alephcore::gateway::handlers::users::UserDeactivationKick {
            connections: server.connections.clone(),
            event_bus: event_bus.clone(),
            // Same Arc the inbound router and the `channel.pairing.*` handlers
            // get below — deactivation withdraws the channel credential from
            // the store those two actually read.
            pairing: channel_pairing_store.clone(),
            // Late-bound: the browser live runtime installs on this same
            // `server` later in boot; deactivation then revokes viewer grants.
            browser_viewer_grants: server.browser_viewer_grant_revocation(),
        };
        let s = users_store.clone();
        server.handlers_mut().register("users.me", move |req| {
            let s = s.clone();
            async move { alephcore::gateway::handlers::users::handle_me(req, s).await }
        });
        let s = users_store.clone();
        server.handlers_mut().register("users.list", move |req| {
            let s = s.clone();
            async move { alephcore::gateway::handlers::users::handle_list(req, s).await }
        });
        // `users.get` — the admin dossier read. Registered here AND in
        // `handlers/mod.rs`'s default registry: a `users.*` method added to
        // only one of the two is the "registration faces, hand-copied" shape
        // this family has four instances of already. The project catalogue is
        // `ProjectStore::shared()`, the same process-wide handle
        // `register_projects_handlers` uses further down, so a dossier's room
        // ids come from the table `projects.list` serves.
        let s = users_store.clone();
        let detail_ctx = alephcore::gateway::handlers::users::UserDetailContext {
            projects: alephcore::projects::ProjectStore::shared(),
        };
        server.handlers_mut().register("users.get", move |req| {
            let s = s.clone();
            let ctx = detail_ctx.clone();
            async move { alephcore::gateway::handlers::users::handle_get(req, s, ctx).await }
        });
        let s = users_store.clone();
        server.handlers_mut().register("users.create", move |req| {
            let s = s.clone();
            async move { alephcore::gateway::handlers::users::handle_create(req, s).await }
        });
        let s = users_store.clone();
        let kick = users_kick;
        server.handlers_mut().register("users.update", move |req| {
            let s = s.clone();
            let kick = kick.clone();
            async move { alephcore::gateway::handlers::users::handle_update(req, s, kick).await }
        });
        // The read face of `security_audit_log`. Registered beside `users.*`
        // because it is the same store handle and the same question: this
        // table's largest producer family is the one those handlers write.
        let s = users_store;
        server
            .handlers_mut()
            .register("security.audit.query", move |req| {
                let s = s.clone();
                async move {
                    alephcore::gateway::handlers::security_audit::handle_query(req, s).await
                }
            });
        // The read face of the per-principal spend ledger (`SpendLedger`,
        // written by the metering floor and the run-admission gate). No
        // store handle to capture: everything it reads
        // (`spend::current_policy`, `spend::global_ledger`) is a
        // process-wide handle already — see `handlers::spend`'s module doc.
        server.handlers_mut().register(
            "spend.query",
            alephcore::gateway::handlers::spend::handle_query,
        );
    }
    // Wire the security store so the WS node connect/disconnect paths can
    // stamp enrolled-node last_seen_at (offline fleet view honesty).
    server.set_security_store(auth_bundle.security_store.clone());
    // Wire the session store so the WS event-delivery loop can resolve
    // session ownership for the owner-scoped event filter (P1 data
    // isolation, spec §5.4 — `event_visibility::EventVisibilityIndex`).
    server.set_session_store(session_store.clone());

    // Dedicated gateway audit pipeline for remote-connection auth forensics
    // (AuthFailure on a rejected remote connect; RateLimited on a flood-guard
    // close). Deliberately decoupled from the content-guardrail audit log so a
    // network-exposed gateway records auth events even when guardrails are off.
    // The drain is idempotent alongside the guard's — both append to
    // `security_audit_log`; the JoinHandle is detached for the process lifetime.
    let (gw_audit_log, gw_audit_rx) = alephcore::security::audit::SecurityAuditLog::new_with_policy(
        256,
        loaded_app_config.security.audit_block_on_full,
    );
    let _gw_audit_drain = alephcore::security::spawn_audit_drain(
        gw_audit_rx,
        auth_bundle.security_store.clone(),
        Some(gw_audit_log.dropped_counter()),
    );
    // Process-wide handle for the `AuthorityChange` producers (users/projects/
    // pairing/ticket/allowed_users) — see `security::audit::install_global`.
    alephcore::security::audit::install_global(&gw_audit_log);
    server.set_audit_log(gw_audit_log);

    // Per-agent signing identities + the signed operation ledger. Installed
    // here because this is where both handles it needs already exist; the
    // writer task is detached for the process lifetime, like the audit drain
    // above. Producers are the tool chokepoint (`tools::scoped`), so the
    // ledger starts recording from the first tool call — it is never a table
    // waiting for a writer that does not exist.
    let _ledger_writer = alephcore::identity::install_from(
        auth_bundle.security_store.clone(),
        auth_bundle.auth_ctx.shared_token_mgr.clone(),
    );

    // Wizard session manager — OnboardingFlow factory replaces the phase-1
    // service_unavailable stubs installed in HandlerRegistry::new. (The
    // device PairingFlow died with the LAN-trust revert.)
    {
        let flow_factory: alephcore::gateway::handlers::wizard::WizardFlowFactory = Arc::new(
            move |wizard_type: &str, _initial: Option<serde_json::Value>| match wizard_type {
                "onboarding" => Some(Box::new(alephcore::wizard::OnboardingFlow::new())
                    as Box<dyn alephcore::wizard::WizardFlow>),
                _ => None,
            },
        );

        let wizard_manager =
            Arc::new(alephcore::gateway::handlers::wizard::WizardSessionManager::new(flow_factory));
        server
            .handlers_mut()
            .install_wizard_handlers(wizard_manager);
    }

    // Safety net: detect plaintext secrets in config (manual edits or LLM writes)
    // and relocate them to the encrypted vault before runtime hydration runs.
    // Strips api_key from in-memory config and persists the cleaned config.
    {
        let vault = &auth_bundle.auth_ctx.shared_token_mgr;
        let migrated = alephcore::gateway::handlers::secret_migration::migrate_all_secrets_to_vault(
            &mut loaded_app_config,
            vault,
        );
        if migrated > 0 && !args.daemon {
            println!("  Secrets migrated to vault: {migrated} (config plaintext stripped)");
        }
    }

    // Resolve API keys from vault into runtime Config (api_key is #[serde(skip_serializing)], never persisted)
    {
        let vault = &auth_bundle.auth_ctx.shared_token_mgr;

        // AI providers hydrate only transport-local copies. The shared Config
        // must retain vault provenance for credential changes and discovery.
        // Generation providers: vault key "gen:<name>"
        // Legacy flat map
        for (name, provider_cfg) in &mut loaded_app_config.generation.providers {
            if provider_cfg.api_key.is_none() {
                if let Ok(Some(secret)) = vault.get_secret(&format!("gen:{name}")) {
                    provider_cfg.api_key = Some(secret.expose().to_string());
                }
            }
        }
        // Typed provider maps (image, video, speech)
        for (name, provider_cfg) in &mut loaded_app_config.generation.image_providers {
            if provider_cfg.api_key.is_none() {
                if let Ok(Some(secret)) = vault.get_secret(&format!("gen:{name}")) {
                    provider_cfg.api_key = Some(secret.expose().to_string());
                }
            }
        }
        for (name, provider_cfg) in &mut loaded_app_config.generation.video_providers {
            if provider_cfg.api_key.is_none() {
                if let Ok(Some(secret)) = vault.get_secret(&format!("gen:{name}")) {
                    provider_cfg.api_key = Some(secret.expose().to_string());
                }
            }
        }
        for (name, provider_cfg) in &mut loaded_app_config.generation.speech_providers {
            if provider_cfg.api_key.is_none() {
                if let Ok(Some(secret)) = vault.get_secret(&format!("gen:{name}")) {
                    provider_cfg.api_key = Some(secret.expose().to_string());
                }
            }
        }

        // Embedding providers: vault key "embed:<id>"
        for provider_cfg in &mut loaded_app_config.memory.embedding.providers {
            if provider_cfg.api_key.is_none() {
                if let Ok(Some(secret)) = vault.get_secret(&format!("embed:{}", provider_cfg.id)) {
                    provider_cfg.api_key = Some(secret.expose().to_string());
                }
            }
        }

        // Search backends: vault key "search:<name>"
        if let Some(ref mut search) = loaded_app_config.search {
            for (name, backend_cfg) in &mut search.backends {
                if backend_cfg.api_key.is_none() {
                    if let Ok(Some(secret)) = vault.get_secret(&format!("search:{name}")) {
                        backend_cfg.api_key = Some(secret.expose().to_string());
                    }
                }
            }
        }

        // NOTE: no vault hydration for `policies.web_fetch.crawl4ai.token`
        // here — that struct field has no reader (the legacy section only
        // feeds `Config::migrate_fetch`, which carries no secret). The fetch
        // provider path resolves `fetch:crawl4ai` / legacy `web_fetch:crawl4ai`
        // straight from the vault where it builds the backend
        // (`fetch_config.test` RPC); materializing the secret into a config
        // struct nobody reads only widened its in-memory footprint.
    }

    // Resolve agent definitions from config (initializes workspace directories)
    let mut agent_resolver = alephcore::AgentDefinitionResolver::new();
    let resolved_agents = agent_resolver.resolve_all(
        &loaded_app_config.agents,
        &loaded_app_config.profiles,
        &loaded_app_config.providers,
    );

    // Find default agent
    let default_agent_id = resolved_agents
        .iter()
        .find(|a| a.is_default)
        .map_or_else(|| "main".to_string(), |a| a.id.clone());

    if !args.daemon {
        for agent in &resolved_agents {
            println!(
                "  Agent '{}': workspace={}",
                agent.id,
                agent.workspace_path.display()
            );
        }
    }

    // Build router from config-driven bindings
    let router = {
        let mut r =
            AgentRouter::from_bindings(loaded_app_config.bindings.clone(), &default_agent_id);
        r.set_session_store(session_store.clone());
        Arc::new(r)
    };

    // Capture the SSRF policy before the config is moved into the Arc, so the
    // task delivery engine's webhook target can honor the user's `[ssrf]` config
    // (mirrors how WebFetch is wired) instead of hardcoded defaults.
    let webhook_ssrf_policy = loaded_app_config.ssrf.clone();

    // Wrap app config in Arc<RwLock> early so agent handlers can read output_mode dynamically
    let app_config = Arc::new(tokio::sync::RwLock::new(loaded_app_config));

    // Bind the real PTY source only after the shared Config exists. The
    // canonical adapter was published during host mount; its weak slot is now
    // connected to this one source, never replaced by a second owner.
    let terminal_source = Arc::new(
        alephcore::capability::tool_adapters::TerminalCapabilitySource::new(
            projection_host.specials(),
            Arc::clone(&capability_policy),
            Arc::downgrade(&projection_host.facade()),
            Arc::clone(&app_config),
        ),
    );
    projection_host
        .facade()
        .bind_terminal_source(Arc::downgrade(&terminal_source))
        .map_err(|error| format!("failed to bind terminal capability source: {error:?}"))?;
    terminal_source
        .bind_handler()
        .map_err(|error| format!("failed to bind terminal capability handler: {error:?}"))?;
    startup_resources.install_terminal_source(terminal_source.clone());
    projection_host
        .register_special_tool_adapters_with_terminal_source(
            tool_registry_phase2.as_ref(),
            Some(&terminal_source),
        )
        .map_err(|error| format!("failed to mount special capability adapters: {error}"))?;

    // One-time migration of legacy Settings-page MCP servers
    // (config.unified_tools.mcp) into the live actor store. Runs after the actor
    // is running with its secret resolver, so imported {{secret:..}} servers can
    // resolve at auto-start. Warn-only; never aborts boot.
    if let Some(ref h) = mcp_handle {
        alephcore::gateway::handlers::mcp_config::migrate_unified_to_actor(
            &app_config,
            h,
            &auth_bundle.auth_ctx.shared_token_mgr,
        )
        .await;
    }

    // Initialize AgentEnvStore early so agent management tools can use it
    let workspace_manager: Option<Arc<alephcore::gateway::AgentEnvStore>> = {
        use alephcore::gateway::AgentEnvStore;
        match AgentEnvStore::with_defaults() {
            Ok(wm) => {
                // The store, not the RPC handlers, is what announces a
                // workspace mutation — so the CLI's writes (same handlers, over
                // IPC) and any in-process mutator emit it too. The `Arc` below
                // is handed to the `workspace_manage` tool as well
                // (`BuiltinToolConfig::workspace_manager`), which is how the
                // model's writes refresh open Panels without the tool knowing a
                // bus exists. Anything that opens its own store instead works
                // perfectly and announces nothing. This is the only production
                // construction site; the rest are tests, which deliberately run
                // without a bus.
                let wm = Arc::new(wm.with_event_bus(event_bus.clone()));
                // Feed config.toml's [profiles.*] into the store. Without this
                // every get_profile() falls back to ProfileConfig::default(),
                // silently discarding model/tool/smart_recall profile settings.
                wm.load_profiles(app_config.read().await.profiles.clone());
                if !args.daemon {
                    println!("Workspace manager initialized (SQLite persistence)");
                }
                Some(wm)
            }
            Err(e) => {
                if !args.daemon {
                    eprintln!(
                        "Warning: Failed to initialize workspace manager: {e}. channels.set_agent/agents.bindings disabled."
                    );
                }
                None
            }
        }
    };

    // Initialize ACP manager if enabled
    let acp_manager = {
        let app_cfg = app_config.read().await;
        if app_cfg.acp.enabled {
            use alephcore::acp::manager::AcpAdapterManager;
            use alephcore::AcpAdapterEntry;

            // Start with preset defaults, then overlay user config
            let mut entries: std::collections::HashMap<String, AcpAdapterEntry> =
                AcpAdapterEntry::all_presets().into_iter().collect();
            for (id, user_entry) in &app_cfg.acp.adapters {
                entries.insert(id.clone(), user_entry.clone());
            }

            let manager = Arc::new(AcpAdapterManager::from_entries(entries));
            let (persistence, persisted) =
                alephcore::acp::manager::wire_persistence(&manager).await;
            startup_resources.install_acp(manager.clone(), persistence);

            // Wire the gateway broadcast hook so panels subscribed to
            // `acp.sessions.changed` get live re-fetch signals on every
            // pool mutation (create / respawn / shutdown / die).
            {
                let bus = event_bus.clone();
                manager
                    .set_gateway_change_hook(std::sync::Arc::new(move || {
                        let frame =
                            alephcore::gateway::events::GatewayEventFrame::AcpSessionsChanged;
                        if let Err(e) = bus.publish_frame(&frame) {
                            tracing::warn!(error = %e, "Failed to publish acp.sessions.changed");
                        }
                    }))
                    .await;
            }

            if !args.daemon {
                println!("ACP harness manager initialized");
            }
            let indexed = manager.index_saved_sessions(persisted);
            if indexed != 0 {
                tracing::info!(count = indexed, "Indexed saved ACP session associations");
            }
            startup_resources.install_acp_projection(
                alephcore::acp::capability::mount_agent_projection(&projection_host, manager.clone()).await?,
            );
            Some(manager)
        } else {
            None
        }
    };

    // Create agent manager (shared between tool config and RPC handlers).
    //
    // The two agent roots go through `agent_resolver`, because that is what
    // rebuilds every agent on the next boot: joining them onto the data root
    // here honoured `ALEPH_HOME` but silently dropped `[agents.defaults]
    // agents_root / workspace_root`. With either configured, this manager
    // reconciled orphan workspaces under a tree nothing used and created the
    // default agent's workspace beside — not inside — the one the resolver
    // addresses. Every provisioning tool reads these roots back off the
    // manager (`config::agent_manager::provisioning_roots`), so this is the
    // one place the rule is applied at runtime.
    //
    // `trash` is deliberately not part of that: it is this manager's own
    // scratch area, not a location `[agents.defaults]` speaks about, so it
    // stays anchored to the data root (which does honour `ALEPH_HOME`, so an
    // isolated test server still never reaches the real one).
    let aleph_dir = alephcore::utils::paths::get_config_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from(".aleph"));
    let (agent_workspace_root, agent_state_root) = {
        let defaults = &app_config.read().await.agents.defaults;
        (
            alephcore::workspace_root_for(defaults),
            alephcore::agents_root_for(defaults),
        )
    };
    let agent_manager = Arc::new(alephcore::AgentManager::new(
        alephcore::Config::effective_path(),
        agent_workspace_root,
        agent_state_root,
        aleph_dir.join("trash"),
    ));

    // Initialize CronService from app config (before agent handlers so tool gets registered)
    let cron_service: Option<SharedCronService> = {
        let app_cfg = app_config.read().await;
        let cron_config = app_cfg.cron.clone();
        drop(app_cfg);

        if cron_config.enabled {
            match CronService::new(cron_config) {
                Ok(svc) => {
                    // Attach the event bus so cron CRUD pushes `cron.job.changed`
                    // frames to subscribers (panel drops 5s polling).
                    let svc = svc.with_event_bus(event_bus.clone());
                    let shared: SharedCronService = Arc::new(tokio::sync::Mutex::new(svc));
                    // Same shape as `goal::init_global` / `looping::init_global`:
                    // `users.update`'s deactivation freeze is a free function
                    // with no injected dependencies and has to reach all three
                    // subsystems that run work on a principal's behalf.
                    alephcore::tasks::cron::init_global(shared.clone());
                    register_cron_handlers(&mut server, &shared, args.daemon);
                    Some(shared)
                }
                Err(e) => {
                    alephcore::tasks::cron::decline_global(
                        "`[cron] enabled = true` but the cron service failed to \
                         start — the accompanying \"Failed to initialize cron \
                         service\" message names the cause. No scheduled job \
                         runs this boot.",
                    );
                    // NOT gated on `!args.daemon` — see the same fix in
                    // `helpers.rs`'s extension-manager arm. The decline above
                    // tells the operator an accompanying message names the
                    // cause; in daemon mode the `eprintln!` below does not run,
                    // so without this line that promise refers to nothing and
                    // `{e}` is lost.
                    tracing::warn!(error = %e, "Failed to initialize cron service; cron disabled");
                    if !args.daemon {
                        eprintln!(
                            "Warning: Failed to initialize cron service: {e}. Cron disabled."
                        );
                    }
                    None
                }
            }
        } else {
            // A different sentence from the `Err` arm above on purpose: this one
            // is a setting an operator chose, that one is a fault they need to
            // fix. One `because` covering both would be actionable for neither.
            alephcore::tasks::cron::decline_global(
                "`[cron] enabled = false`: no scheduler runs in this process, so \
                 the deactivation freeze in `users.update` reports `crons: 0` \
                 whether or not the user owns any.",
            );
            if !args.daemon {
                println!("Cron service: disabled");
                println!();
            }
            None
        }
    };

    // Initialize HeartbeatService from app config
    let heartbeat_service: Option<SharedHeartbeatService> = {
        let app_cfg = app_config.read().await;
        let hb_config = app_cfg.heartbeat.clone();
        drop(app_cfg);

        if hb_config.enabled {
            match alephcore::utils::paths::get_data_dir() {
                Ok(dir) => {
                    let hb_db_path = dir.join("heartbeat.db");
                    match HeartbeatStore::open(&hb_db_path) {
                        Ok(store) => {
                            // Mirror cron: wire the event bus for
                            // `heartbeat.task.changed` push.
                            let svc = HeartbeatService::new(store, hb_config)
                                .with_event_bus(event_bus.clone());
                            let shared: SharedHeartbeatService =
                                Arc::new(tokio::sync::Mutex::new(svc));
                            // Same shape as `cron::init_global`: the
                            // deactivation freeze in `users.update` is a free
                            // function with no injected dependencies and has
                            // to reach every subsystem that runs work on a
                            // principal's behalf. Injecting this handle into
                            // the timer loop alone left the freeze with no
                            // name to call.
                            alephcore::tasks::heartbeat::init_global(shared.clone());
                            register_heartbeat_handlers(&mut server, &shared, args.daemon);
                            Some(shared)
                        }
                        Err(e) => {
                            alephcore::tasks::heartbeat::decline_global(
                                "`[heartbeat] enabled = true` but the heartbeat \
                                 store would not open — the accompanying \
                                 \"Failed to initialize heartbeat service\" \
                                 message names the cause. No heartbeat task \
                                 runs this boot, and `users.update` reports its \
                                 heartbeat leg unmeasured.",
                            );
                            // NOT gated on `!args.daemon`, matching the cron
                            // arm: the decline above promises an accompanying
                            // message names the cause, and in daemon mode the
                            // `eprintln!` below does not run.
                            tracing::warn!(error = %e, "Failed to open the heartbeat store; heartbeat disabled");
                            if !args.daemon {
                                eprintln!(
                                    "Warning: Failed to initialize heartbeat service: {e}. Heartbeat disabled."
                                );
                            }
                            None
                        }
                    }
                }
                Err(e) => {
                    // A third sentence, not a reuse of the one above: a store
                    // that will not open and a data directory that will not
                    // resolve are different faults with different fixes, and
                    // `because` is quoted verbatim to an operator.
                    alephcore::tasks::heartbeat::decline_global(
                        "`[heartbeat] enabled = true` but the data directory \
                         would not resolve, so the heartbeat store was never \
                         opened. No heartbeat task runs this boot, and \
                         `users.update` reports its heartbeat leg unmeasured.",
                    );
                    if !args.daemon {
                        eprintln!(
                            "Warning: Failed to resolve data directory: {e}. Heartbeat disabled."
                        );
                    }
                    tracing::warn!(error = %e, "Failed to resolve data directory; heartbeat disabled");
                    None
                }
            }
        } else {
            // A different sentence from the two `Err` arms above on purpose:
            // this one is a setting an operator chose, those are faults they
            // need to fix. One `because` covering all three would be
            // actionable for none.
            alephcore::tasks::heartbeat::decline_global(
                "`[heartbeat] enabled = false`: no heartbeat scheduler runs in \
                 this process, so the deactivation freeze in `users.update` \
                 cannot measure its heartbeat leg and says so rather than \
                 reporting a zero.",
            );
            if !args.daemon {
                println!("Heartbeat service: disabled");
                println!();
            }
            None
        }
    };

    // A2A outbound tool handle — created empty so the builtin tool registry
    // (built inside register_agent_handlers) can register the `a2a_delegate` /
    // `a2a_agents` tools. The A2A subsystem fills it below once A2ASubAgent and
    // CardRegistry exist. `None` when A2A is disabled (tools then not registered).
    let a2a_tool_handle: Option<alephcore::builtin_tools::A2AToolHandle> =
        if app_config.read().await.a2a.enabled {
            Some(alephcore::builtin_tools::new_a2a_tool_handle())
        } else {
            None
        };

    // P4 T5: open the CatalogCache early so hub tools (hub_catalog_sync
    // and T6–T8) can be wired into BuiltinToolConfig. Uses the same path as
    // the extensions.* gateway handlers below — both share the same SQLite
    // file via separate connections (rusqlite file-level locking).
    let (early_catalog_cache, early_marketplace_configs) = {
        use alephcore::extension::marketplace::types::MarketplaceConfig;
        let catalog_path = alephcore::discovery::aleph_home_dir()
            .map(|d| d.join("hub_catalog.db"))
            .unwrap_or_else(|_| std::path::PathBuf::from("hub_catalog.db"));
        match alephcore::hub::cache::CatalogCache::open(&catalog_path) {
            Ok(cache) => {
                let configs: std::collections::HashMap<String, MarketplaceConfig> = {
                    let cfg = app_config.read().await;
                    alephcore::extension::marketplace::configs_from_entries(
                        &cfg.plugin_marketplaces,
                    )
                };
                // Cold-start: seed official catalog (MCP + skills) into the aleph-hub slot if empty.
                alephcore::hub::primer::prime_official_catalog_if_empty(&cache).await;
                (Some(std::sync::Arc::new(cache)), Some(configs))
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "Failed to open hub_catalog.db for hub tools; hub_catalog_sync will be unavailable"
                );
                (None, None)
            }
        }
    };

    alephcore::tools::in_flight::set_global_in_flight_tool_calls(
        alephcore::tools::in_flight::InFlightToolCalls::new(),
    );

    // Whiteboard canvas store (<data_dir>/canvas), event-bus-wired so every
    // committed apply announces itself (Task 9 fills the frame). Built BEFORE
    // agent_init so the same Arc can feed `BuiltinToolConfig` (Task 10): the
    // tool face and the RPC face must share the one instance that owns the
    // per-canvas locks and the bus. A root that cannot be created degrades to
    // the phase-1 SERVICE_UNAVAILABLE placeholders instead of failing boot.
    let canvas_store = match alephcore::utils::paths::get_canvas_root() {
        Ok(root) => Some(Arc::new(
            alephcore::canvas::CanvasStore::new(root).with_event_bus(event_bus.clone()),
        )),
        Err(e) => {
            if !args.daemon {
                eprintln!("Warning: canvas root unavailable: {e}. Canvas RPCs disabled.");
            }
            tracing::warn!(error = %e, "canvas root unavailable; canvas.* stays SERVICE_UNAVAILABLE");
            None
        }
    };
    if let Some(canvas_store) = &canvas_store {
        register_canvas_handlers(&mut server, canvas_store, args.daemon);
        // The SAME Arc, for the `/canvas-asset/...` capability byte route in
        // `build_router` — a second store instance would split the
        // per-canvas critical sections in two.
        server.set_canvas_store(canvas_store.clone());
    }

    let computer_use_provider = Arc::new(
        alephcore::gateway::desktop_capability::provider::ComputerUseProvider::bundled(
            std::env::current_exe()?,
            (&app_config.read().await.policies.computer_use).into(),
        ),
    );
    alephcore::install_computer_use_provider(computer_use_provider.clone());
    startup_resources.install_computer_use(computer_use_provider.clone());
    let agent_result = register_agent_handlers(
        &mut server,
        session_store.clone(),
        event_bus.clone(),
        router.clone(),
        &full_config,
        &*app_config.read().await,
        app_config.clone(),
        memory_runtime.clone(),
        raw_store.clone(),
        workspace_manager.clone(),
        agent_manager.clone(),
        acp_manager.clone(),
        Arc::downgrade(&projection_host.facade()),
        a2a_tool_handle.clone(),
        cron_service.clone(),
        heartbeat_service.clone(),
        args.daemon,
        auth_bundle.auth_ctx.shared_token_mgr.clone(),
        auth_bundle.security_store.clone(),
        Some(sandbox.clone()),
        early_catalog_cache,
        early_marketplace_configs,
        mcp_handle.clone(),
        canvas_store.clone(),
        tool_registry_phase2.clone(),
        diagnostics_control,
        Arc::clone(&capability_policy),
    )
    .await?;
    if app_config.read().await.memory.enabled {
        memory_runtime.start().await?;
    }

    // MCP tool bridge — now that `agent_result.tool_catalog` exists,
    // spawn the bridge with the tool-catalog handle so each registered MCP
    // tool also gets an `McpServerProbe` attached to the shared
    // `ToolHealthCache`. The bridge subscribes to manager events *and*
    // reconciles once against the servers already running — the auto-start
    // above happens inside `McpManagerActor::run`, i.e. long before this
    // point, so an events-only bridge would never see the servers this
    // deployment actually has (see `spawn_tool_bridge`).
    if let Some(ref h) = mcp_handle {
        std::mem::drop(alephcore::mcp::spawn_tool_bridge(
            h.clone(),
            tool_registry_phase2.clone(),
            agent_result.tool_catalog.clone(),
        ));

        // Plugin MCP servers, memory extensions and services are mounted by
        // `load_all` itself (the handles were installed in `agent_init` before the
        // first load — `boot_order_tests`), so there is no catch-up task here any
        // more. Servers a mount enqueued before this bridge subscribed are picked
        // up by its reconcile pass.
        // Sibling publisher: subscribe to the same manager event stream and
        // emit `tools.changed` whenever an MCP server announces a catalog
        // mutation (start / stop / crash / list_changed). Lives next to the
        // tool bridge instead of inside it so `mcp/` stays free of any
        // gateway dependency.
        {
            use alephcore::mcp::manager::McpManagerEvent;
            use tokio::sync::broadcast::error::RecvError;
            let mut events = h.subscribe();
            let sink = tools_changed_sink.clone();
            tokio::spawn(async move {
                loop {
                    match events.recv().await {
                        Ok(event) => {
                            let (scope_detail, should_emit) = match event {
                                McpManagerEvent::ToolsChanged {
                                    server_id,
                                    tool_count,
                                } => (
                                    serde_json::json!({
                                        "server_id": server_id,
                                        "tool_count": tool_count,
                                        "change": "list_changed",
                                    }),
                                    true,
                                ),
                                McpManagerEvent::ServerStarted { server_id, .. } => (
                                    serde_json::json!({
                                        "server_id": server_id,
                                        "change": "started",
                                    }),
                                    true,
                                ),
                                McpManagerEvent::ServerStopped { server_id, .. }
                                | McpManagerEvent::ServerCrashed { server_id, .. }
                                | McpManagerEvent::ServerRemoved { server_id, .. } => (
                                    serde_json::json!({
                                        "server_id": server_id,
                                        "change": "removed",
                                    }),
                                    true,
                                ),
                                _ => (serde_json::Value::Null, false),
                            };
                            if should_emit {
                                sink.publish("mcp", scope_detail);
                            }
                        }
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => break,
                    }
                }
                tracing::debug!("MCP tools.changed publisher exiting");
            });
        }
        if !args.daemon {
            println!("MCP tool bridge wired");
        }
    }

    // Register TeamEventLogger on GlobalBus.
    // The handler never publishes back through `EventContext`, so no bus
    // context is needed — the trait still takes `&EventContext` for forward
    // compatibility, so we pass a default.
    //
    // The subscription is AWAITED, not spawned: `team_events` is the only
    // production writer of the durable team timeline, and the bus is
    // notification-only with no replay — an event broadcast before the
    // subscription exists is gone for good. A subscriber that is merely
    // *scheduled* is a subscriber that is not listening yet (same rule as
    // `gateway::announce_delivery`).
    if let Some(event_store) = agent_result.event_store.clone() {
        {
            use alephcore::event::{EventContext, EventFilter, EventHandler, GlobalBus};
            use alephcore::teams::events::TeamEventLogger;

            let team_logger = Arc::new(TeamEventLogger::new(event_store));
            let ctx = EventContext::new();

            // Drive the subscription from the handler's own contract so the
            // boot filter can never drift from what `handle` actually acts
            // on — a new team event type can then no longer be produced
            // without the durable log seeing it.
            let team_subs = team_logger.subscriptions();
            let _team_sub = GlobalBus::global()
                .subscribe_async(
                    EventFilter::new(team_subs),
                    move |global_event| {
                        let handler = team_logger.clone();
                        let event = global_event.event;
                        let session_id = global_event.source_session_id;
                        let ctx = ctx.clone();
                        tokio::spawn(async move {
                            match handler.handle(&event, &ctx).await {
                                Ok(follow_ups) => {
                                    for follow_up in follow_ups {
                                        GlobalBus::global()
                                            .broadcast(handler.name(), &session_id, follow_up)
                                            .await;
                                    }
                                }
                                Err(e) => tracing::warn!(handler = handler.name(), error = %e, "TeamEventLogger handle error"),
                            }
                        });
                    },
                )
                .await;

            tracing::info!("Team event handlers registered (TeamEventLogger)");
        };
    }

    // Register TeamNotifier on GlobalBus — routes autonomous dispatcher task
    // outcomes to the team leader's inbox (R5: AI proactively reaches the user).
    if let (Some(team_store), Some(coord_store), Some(msg_router)) = (
        agent_result.team_store.clone(),
        agent_result.coord_task_store.clone(),
        agent_result.message_router.clone(),
    ) {
        {
            use alephcore::event::{EventContext, EventFilter, EventHandler, GlobalBus};
            use alephcore::teams::messages::{Aggregator, AggregatorConfig};
            use alephcore::teams::TeamNotifier;

            // Wrap the router so concurrent task-completion / failure-storm
            // notifications coalesce into a single leader delivery (see
            // TeamNotifier module docs).
            let sink = Aggregator::new(msg_router, AggregatorConfig::default());
            let notifier = Arc::new(TeamNotifier::new(team_store, coord_store, sink));
            let ctx = EventContext::new();

            // Drive the subscription from the handler's own contract so the
            // boot filter can never drift from what `handle` actually acts
            // on — notably `TeamTaskUpdated`/"waiting_review", the leader
            // nudge that keeps a review-gated DAG from stalling silently.
            let notifier_subs = notifier.subscriptions();
            let _notifier_sub = GlobalBus::global()
                .subscribe_async(
                    EventFilter::new(notifier_subs),
                    move |global_event| {
                        let handler = notifier.clone();
                        let event = global_event.event;
                        let session_id = global_event.source_session_id;
                        let ctx = ctx.clone();
                        tokio::spawn(async move {
                            match handler.handle(&event, &ctx).await {
                                Ok(follow_ups) => {
                                    for follow_up in follow_ups {
                                        GlobalBus::global()
                                            .broadcast(handler.name(), &session_id, follow_up)
                                            .await;
                                    }
                                }
                                Err(e) => tracing::warn!(handler = handler.name(), error = %e, "TeamNotifier handle error"),
                            }
                        });
                    },
                )
                .await;
            tracing::info!("Team notifier registered (TeamNotifier)");
        };
    }

    // Register the subagent completion announcer — background subagent
    // results proactively drive one turn on the parent session instead of
    // waiting for the LLM to poll the tracker (R5; see
    // gateway::subagent_announce module docs).
    if let (Some(announce_adapter), Some(announce_registry)) = (
        agent_result.execution_adapter.clone(),
        agent_result.agent_registry.clone(),
    ) {
        alephcore::gateway::subagent_announce::spawn_subagent_announce(
            announce_adapter.clone(),
            announce_registry.clone(),
            server.event_bus().clone(),
        )
        .await;
        // The same proactive arrival for the other kind of work that outlives
        // the run which started it: a finished background `bash` job. Both
        // announcers share one delivery ladder
        // (`gateway::announce_delivery`); what differs is the event and the
        // notice.
        alephcore::gateway::process_announce::spawn_process_announce(
            announce_adapter,
            announce_registry,
            server.event_bus().clone(),
        )
        .await;
    }

    // Reconcile background sub-agents orphaned by the previous daemon and tell
    // each affected parent session once. MUST stay after the announcer above:
    // the grouped `SubAgentCompleted` broadcast has no subscriber before that
    // (§9 — reconcile *after* subscribing). Fail-soft either way: the
    // tombstones land on disk regardless and `subagent check_status` answers
    // from them, so a missing data dir costs the notice, not the record.
    match alephcore::utils::paths::get_background_subagents_dir() {
        Ok(dir) => {
            let orphans =
                alephcore::agents::background_persistence::init_and_announce_orphans(dir).await;
            if orphans > 0 {
                tracing::info!(
                    orphans,
                    "Reconciled background sub-agents orphaned by a previous process"
                );
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "Background sub-agent persistence disabled (no data dir)");
        }
    }

    // Same reconcile for background `bash` jobs, whose registry is likewise
    // pure process memory. MUST stay after the process announcer above, for the
    // reason the sub-agent block gives: it hands back completions the previous
    // daemon finished but never announced, and a broadcast with no subscriber
    // is a promise withdrawn in silence (§9 — reconcile *after* subscribing).
    // The tombstone half has no such requirement and never did. Fail-soft the
    // same way: a missing data dir costs the durability, not the boot.
    match alephcore::utils::paths::get_background_processes_dir() {
        Ok(dir) => {
            let interrupted =
                alephcore::builtin_tools::process_journal::init_and_announce(dir).await;
            if interrupted > 0 {
                tracing::info!(
                    interrupted,
                    "Tombstoned background bash jobs left running by a previous process"
                );
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "Background bash job journal disabled (no data dir)");
        }
    }

    // Arm the busy-input wait lane's crash journal (record-only here; the
    // reinjection of survivors runs later, beside the ResumeCoordinator scan,
    // once the execution adapter / agent registry / event bus exist).
    // Fail-soft like the journals above: a missing data dir costs durability,
    // not boot.
    match alephcore::utils::paths::get_busy_queue_dir() {
        Ok(dir) => alephcore::gateway::busy_queue::durable::init(dir),
        Err(e) => {
            tracing::warn!(error = %e, "Busy-queue journal disabled (no data dir)");
        }
    }

    // Register the subagent tree relay — live spawn/progress/settle events are
    // republished to panels under `run.subagent_tree` for the background
    // sub-agent tree view (pure observability; no parent turn driven).
    alephcore::gateway::subagent_tree_relay::spawn_subagent_tree_relay(server.event_bus().clone());

    // Wire OpenAI-compatible API dependencies into GatewayServer
    server.execution_adapter = agent_result.execution_adapter.clone();
    server.openai_agent_registry = agent_result.agent_registry.clone();
    {
        let app_cfg = app_config.read().await;
        // Build model → HttpProvider map from configured providers
        let mut provider_map = std::collections::HashMap::new();
        let mut provider_owners = std::collections::HashMap::new();
        let mut provider_configs = Vec::new();
        let mut providers = app_cfg.providers.iter().collect::<Vec<_>>();
        providers.sort_by_key(|(left, _)| *left);
        for (name, config) in providers {
            provider_configs.push((name.clone(), config.clone()));
            match build_http_provider(name, config) {
                Ok(http_provider) => {
                    let provider = Arc::new(http_provider);
                    for model in &config.models {
                        if let Some(existing) = provider_owners.get(model) {
                            tracing::warn!(
                                model = %model,
                                first_provider = %existing,
                                duplicate_provider = %name,
                                "multiple providers claim the same model; using the first provider"
                            );
                            continue;
                        }
                        provider_owners.insert(model.clone(), name.clone());
                        provider_map.insert(model.clone(), provider.clone());
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        provider = %name,
                        error = %error,
                        "provider failed to build; its models are unavailable"
                    );
                }
            }
        }
        server.openai_provider_map = Arc::new(provider_map);
        server.openai_provider_configs = provider_configs;
    }
    server.memory_runtime = Some(memory_runtime.clone());

    // Phase 5 Task 9: assemble the Orchestrator once all five input services
    // are available. Gated on `default_provider` + `session_service_for_orchestrator`
    // because both are required by `AgentHarnessRunner`. Failure is warn-only —
    // the rest of boot continues without flow composition, preserving Phase 4
    // behaviour until Task 10 consumes `server.orchestrator`.
    let mut codex_named_route = None;
    if let (Some(default_provider), Some(session_service)) = (
        agent_result.default_provider.clone(),
        session_service_for_orchestrator.clone(),
    ) {
        // Step 5: prefer the live `MultiProviderRegistry` as the default-provider
        // handle so UI-driven `set_default` swaps reach the harness on the next
        // turn without a restart. Fall back to a static snapshot for env-only
        // boot paths that never construct a registry.
        let default_handle: Arc<dyn alephcore::providers::DefaultProviderHandle> =
            if let Some(reg) = agent_result.multi_registry.clone() {
                reg as Arc<dyn alephcore::providers::DefaultProviderHandle>
            } else {
                Arc::new(alephcore::providers::StaticDefault::new(
                    default_provider.clone(),
                ))
            };
        // The Orchestrator needs `alephcore::agents::AgentRegistry` (AgentDef
        // catalogue), which is a different type from the
        // `gateway::AgentRegistry` held in `agent_result`. We instantiate a
        // fresh one from the same `builtin_agents()` catalogue used by
        // `tools.effective`. PHASE-6: unify with per-session AgentRegistry.
        let orchestrator_agent_registry =
            Arc::new(alephcore::agents::AgentRegistry::with_builtins());
        let cfg_snapshot = app_config.read().await.clone();
        let stop_hook_configs = cfg_snapshot.stop_hooks.clone();
        let primary_provider_key = cfg_snapshot
            .general
            .default_provider
            .clone()
            .unwrap_or_default();
        // Gateway always supplies a per-request `ScopedToolService` via
        // `FlowRequest::tool_service`, so the runner's fallback is never
        // reached in production — `NullToolService` is the fail-closed
        // placeholder. See `src/tools/null.rs` and the deletion record in
        // `docs/superpowers/specs/2026-05-19-hitl-loop-closure-design.md` §8.
        let tool_service: Arc<dyn alephcore::tools::service::ToolService> =
            Arc::new(alephcore::tools::NullToolService::new());
        match initialize_orchestrator(
            &cfg_snapshot,
            &primary_provider_key,
            orchestrator_agent_registry,
            session_service,
            tool_service,
            default_handle,
            sandbox.clone(),
            &stop_hook_configs,
            agent_result.memory_context_provider.clone(),
            Some(raw_store.clone()),
            agent_result.tool_catalog.clone(),
            auth_bundle.auth_ctx.shared_token_mgr.clone(),
            auth_bundle.auth_ctx.security_store.clone(),
            epoch_registrar_for_orchestrator,
            mcp_handle.clone(),
            // The MCP `tool_registry_phase2` is the registry the live agent
            // loop resolves tool names against, so it is the only lookup whose
            // generation can back a durable `ToolCallRequested.identity`.
            Some(tool_registry_phase2.clone()),
        )
        .await
        {
            Ok((orch, named_route)) => {
                codex_named_route = named_route;
                // Inject orchestrator into ExecutionEngine via the shared OnceLock.
                if let Some(ref cell) = agent_result.orchestrator_cell {
                    if cell.set(orch.clone()).is_err() {
                        tracing::warn!("Failed to set orchestrator cell: cell already initialized");
                    }
                }
                // Register chat.context_estimate now that the orchestrator (and its harness)
                // exist. Captures the harness handle so the gauge can show an estimated
                // occupancy for sessions that never ran an LLM turn. Registered here (not in
                // register_common_handlers) because that seam has no orchestrator handle.
                // `session_store` rides along for the P1 visibility gate — the estimate is
                // derived from the addressed session's event log and pinned model, so it is
                // caller-dependent data (see the handler's doc).
                {
                    let harness = orch.harness.clone();
                    let estimate_sessions = session_store.clone();
                    server
                        .handlers_mut()
                        .register("chat.context_estimate", move |req| {
                            let harness = harness.clone();
                            let sessions = estimate_sessions.clone();
                            async move {
                                alephcore::gateway::handlers::chat::handle_context_estimate(
                                    req, harness, sessions,
                                )
                                .await
                            }
                        });
                }
                server.orchestrator = Some(orch.clone());
                {
                    let flow_dir = match alephcore::discovery::aleph_home_dir() {
                        Ok(home) => home.join("flows"),
                        Err(e) => {
                            tracing::warn!(
                                error = %e,
                                "flow reload handler disabled: cannot resolve aleph home"
                            );
                            PathBuf::new()
                        }
                    };
                    if !flow_dir.as_os_str().is_empty() {
                        alephcore::gateway::handlers::flow_admin::register_flow_admin_handlers(
                            server.handlers_mut(),
                            orch,
                            flow_dir,
                        );
                    }
                }
                if !args.daemon {
                    println!("Orchestrator: assembled (Phase 5)");
                }
            }
            Err(e) => {
                // Safe to stamp even for the slots `initialize_orchestrator`
                // installed before it failed: `decline` is first-writer-wins, so
                // it is a no-op once `install` has stamped. The reverse order is
                // the hazard, and it cannot arise here.
                decline_orchestrator_slots(
                    "assembling the Orchestrator failed partway through — the \
                     accompanying \"Failed to assemble Orchestrator\" warning \
                     names the error. Everything it installs after the failure \
                     point is absent.",
                );
                tracing::warn!(error = %e, "Failed to assemble Orchestrator — flow composition disabled");
            }
        }
    } else {
        // `tracing` routes to the log file in daemon mode, so this diagnostic
        // must NOT be gated on `!args.daemon` — daemon is the production path
        // where a silently disabled orchestrator is hardest to notice.
        //
        // Four capability handles are installed INSIDE `initialize_orchestrator`,
        // unconditionally, so nothing at their own call sites can record this
        // absence: the conditional is here, one call frame up. One of the four
        // (`providers/pinnable-set`) fails OPEN.
        decline_orchestrator_slots(
            "the Orchestrator was never assembled: this boot has no default \
             provider, or no session service, or neither. Configure a provider \
             under `[providers]` and set `[general] default_provider`.",
        );
        tracing::info!("Orchestrator: skipped (no default provider or session service available)");
    }

    // P1 fix: close the open-auth gap on `/v1/*`. Snapshot the current
    // bearer token from SharedTokenManager so the OpenAI-compat handler
    // can reject mismatched bearers with 401 before they reach the
    // per-agent busy-lock or upstream LLM.
    //
    // ⚠️ KNOWN GAP — the trade-off recorded here until 2026-08-29 read "token
    // rotation requires a server restart — acceptable trade-off for
    // single-user self-hosted deployments", and it stated only the harmless
    // half. Being a snapshot has TWO directions, and the one that was never
    // written down is the expensive one:
    //   · the operator's NEW token 401s on `/v1/*` until restart (the half the
    //     old note described — annoying, reads as "the OpenAI API broke");
    //   · the LEAKED OLD token keeps running full agent turns through
    //     `ExecutionAdapter` on `/v1/chat/completions` until restart — i.e.
    //     `gateway.token.rotate`, which `handlers/gateway_token.rs` and
    //     `SECURITY.md` both describe without qualification as the "revoke all
    // Snapshot removed: `OpenAiApiState::api_token` is now a closure that
    // reads `SharedTokenManager::get_current_token()` at request time, so a
    // `gateway.token.rotate` immediately revokes the previous bearer for
    // `/v1/*` routes (previously the snapshot was taken at boot and the
    // rotated-out token remained valid indefinitely). The `openai_api_token`
    // field on `GatewayServer` is kept around only as a debug-time sanity
    // check; the auth path does not read it.
    tracing::debug!(
        current_token_present = auth_bundle
            .auth_ctx
            .shared_token_mgr
            .get_current_token()
            .is_some(),
        "OpenAI compat routes now read bearer from SharedTokenManager closure"
    );

    // Spec C: mount /v1/admin IPC router for CLI subcommands routed via
    // LockOrIpc when this server holds the singleton lock. Bearer auth is
    // enforced by the existing OpenAI-compat handler upstream.
    {
        let admin_state = alephcore::gateway::admin_api::AdminApiState {
            shared_token: auth_bundle.auth_ctx.shared_token_mgr.clone(),
            agent_manager: agent_manager.clone(),
            session_store: session_store.clone(),
            memory_runtime: Some(memory_runtime.clone()),
        };
        server.set_admin_router(alephcore::gateway::admin_api::router(admin_state));
    }

    let config_patcher = {
        let config_path = alephcore::Config::effective_path();
        let backup = alephcore::ConfigBackup::new(alephcore::ConfigBackup::default_dir()?, 10);
        // Wire the vault so a `health_check` provider patch (self_config
        // verify / Panel config.patch) can probe live reachability with the
        // same `ai:<name>` key resolution the connectivity doctor uses.
        Arc::new(
            alephcore::ConfigPatcher::new(app_config.clone(), config_path, backup)
                .with_vault(auth_bundle.auth_ctx.shared_token_mgr.clone())
                .with_event_bus(event_bus.clone())
                .with_terminal_capability_source(terminal_source.clone())
                .with_memory_runtime(memory_runtime.clone()),
        )
    };
    let app_config_for_channels = app_config.clone();
    let app_config_for_reload = app_config.clone();
    let app_config_for_oauth = app_config.clone();
    // Clone here so `app_config` remains available for downstream wiring
    // (e.g. the task reaper that reads `tasks_reaper` after handlers are
    // registered). `register_config_handlers` owns it via `Arc`, so the
    // extra reference count is the only cost.
    let config_patcher = register_config_handlers(
        &mut server,
        app_config.clone(),
        config_patcher,
        event_bus.clone(),
        agent_result.multi_registry.clone(),
        auth_bundle.auth_ctx.shared_token_mgr.clone(),
        acp_manager.clone(),
        mcp_handle.clone(),
    );
    let mut builtin_registration_scope: Option<alephcore::tools::ToolRegistrationScope> = None;
    // Config-patching tools use the same `ConfigPatcher`; it is built after
    // the registry, so we late-bind it now. Both `Arc`s are cheap clones.
    if let Some(tool_registry) = agent_result.tool_registry.as_ref() {
        BuiltinToolRegistry::set_config_patcher(tool_registry.as_ref(), config_patcher.clone());

        // Give `self_config` the same `ConfigChanged` broadcast the RPC
        // `config.patch` handler emits, so LLM-driven writes (update_config /
        // rollback) don't leave connected Panels rendering stale config.
        let bus = event_bus.clone();
        BuiltinToolRegistry::set_config_broadcaster(
            tool_registry.as_ref(),
            Arc::new(move |path: &str, sections: &[String]| {
                if let Err(e) = alephcore::gateway::handlers::config::broadcast_config_changed(
                    &bus, path, sections,
                ) {
                    tracing::warn!(error = %e, "Failed to broadcast ConfigChanged for self_config write");
                }
            }),
        );

        // Register builtin tool routers against the MCP-bridged
        // `tool_registry_phase2`. The returned scope is the only handle that
        // can deterministically undo every router this call installed; stash
        // it into the outer `builtin_registration_scope` so teardown (after
        // `run_until_shutdown`) can dispose it before the registries
        // themselves drop.
        let names: Vec<_> = tool_registry
            .unified_tools()
            .map(|t| t.name.clone())
            .collect();
        let inner: Arc<dyn alephcore::executor::ToolRegistry> = tool_registry.clone();
        match alephcore::tools::handlers::builtin::register_builtin_routers_with_computer_use(
            &tool_registry_phase2,
            inner,
            names,
            Some(computer_use_provider.clone()),
        )
        .await
        {
            Ok(scope) => {
                builtin_registration_scope = Some(scope);
            }
            Err(e) => {
                tracing::warn!(error = %e, "failed to register builtin tool routers");
            }
        }
    }

    // MCP server face (`/mcp`, spec §3.7). Built over the SAME
    // `BuiltinToolRegistry` the run loop dispatches through, mounted on the
    // gateway router, and installed process-wide so
    // `extension::lifecycle::after_transition` can broadcast
    // `notifications/tools/list_changed`. Declined — with the reason on the
    // capability roster — when the operator turned it off or there is no
    // registry to serve (simulated mode).
    {
        let mcp_server_cfg = app_config.read().await.mcp_server.clone();
        match (mcp_server_cfg.enabled, agent_result.tool_registry.as_ref()) {
            (false, _) => {
                alephcore::gateway::mcp_face::decline_mcp_face("[mcp_server] enabled = false");
            }
            (true, None) => {
                alephcore::gateway::mcp_face::decline_mcp_face(
                    "no tool registry: simulated mode (no provider API key), nothing to serve on /mcp",
                );
            }
            (true, Some(tool_registry)) => {
                let registry: Arc<dyn alephcore::executor::ToolRegistry> = tool_registry.clone();
                let face = Arc::new(
                    alephcore::gateway::mcp_face::McpFace::new_with_canonical_source(
                        &mcp_server_cfg,
                        registry,
                        tool_registry.unified_tools().cloned().collect(),
                        Some(app_config.clone()),
                        agent_result.tool_catalog.as_ref().map(|c| c.health()),
                        server.operator_presence_probe(),
                        Arc::clone(&tool_registry_phase2),
                        projection_host.clone(),
                        Arc::clone(&capability_policy),
                    ),
                );
                // G5, runtime half: every configured name the catalogue does
                // not know at boot. A warning, not a refusal — bridged MCP
                // tools register asynchronously and a name that belongs to
                // one serves as soon as its server is up. The same derivation
                // runs again after a live `expose` change (P6.9).
                let unknown = face.unknown_expose();
                for name in &unknown {
                    tracing::warn!(
                        tool = %name,
                        "[mcp_server].expose names a tool this server does not know at boot; \
                         it will not appear in tools/list unless a plugin or MCP server registers it"
                    );
                }
                if !args.daemon {
                    println!(
                        "  MCP server face: /mcp ({} tools exposed{})",
                        mcp_server_cfg.expose.len(),
                        if unknown.is_empty() {
                            String::new()
                        } else {
                            format!(", {} unknown at boot — see log", unknown.len())
                        }
                    );
                }
                server.set_mcp_face(face.clone());
                alephcore::gateway::mcp_face::install_mcp_face(face);
            }
        }
    }

    // Resolve the Linux installation once at boot, not from a turn or a live
    // settings update. Release the config lock before filesystem validation.
    #[cfg(target_os = "linux")]
    let offline_stt_installation = {
        let offline_stt = app_config.read().await.desktop.offline_stt.clone();
        offline_stt.and_then(|config| {
            let (Some(executable), Some(model)) = (config.executable, config.model) else {
                tracing::warn!("desktop.offline_stt requires both executable and model");
                return None;
            };
            match aleph_desktop_linux::OfflineSttInstallation::new(executable, model) {
                Ok(installation) => Some(installation),
                Err(error) => {
                    tracing::warn!(%error, "invalid desktop.offline_stt installation");
                    None
                }
            }
        })
    };
    register_voice_capability_handlers(
        &mut server,
        app_config.clone(),
        agent_result.generation_registry.clone(),
        auth_bundle.auth_ctx.shared_token_mgr.clone(),
        #[cfg(target_os = "macos")]
        offline_speech_root,
        #[cfg(target_os = "linux")]
        offline_stt_installation,
    );

    register_session_handlers(
        &mut server,
        &session_store,
        &raw_store,
        &memory_runtime,
        Some(agent_result.run_manager.clone()),
        Some(app_config.clone()),
        args.daemon,
    );
    // Artifact metadata (`artifacts.list`, `session.export_html`). The byte
    // route itself is plain HTTP on the axum router; these RPCs are what mint
    // the capability that authorises it.
    register_artifact_handlers(&mut server, &session_store, args.daemon);
    // `subagent.tree` needs `SessionStore` for P1 per-user tree visibility
    // (spec §11-1c) — override the phase-1 placeholder registered at
    // `HandlerRegistry::new()` now that the store exists.
    {
        let sessions = session_store.clone();
        server.handlers_mut().register("subagent.tree", move |req| {
            let sessions = sessions.clone();
            async move { alephcore::gateway::handlers::subagent::handle_tree(req, sessions).await }
        });
    }
    register_memory_handlers(
        &mut server,
        &raw_store,
        &event_bus,
        &app_config,
        // Curated (`MEMORY.md`) hot-tier RPCs resolve their per-scope store
        // through the same provider the `remember` tool uses, so the Panel
        // reads exactly the file the tool writes. `None` in a gateway with no
        // agent runtime: those three methods then answer SERVICE_UNAVAILABLE
        // rather than serving a convincing empty hot tier.
        agent_result.memory_context_provider.clone(),
        &memory_runtime,
        args.daemon,
    );
    register_session_management_handlers(
        &mut server,
        &markdown_session_store,
        &session_store,
        args.daemon,
    );
    // Install the same store for the HTTP attachment route.
    server.set_markdown_session_store(markdown_session_store.clone());
    let daemon_shutdown = Arc::new(tokio::sync::Notify::new());
    register_daemon_handlers(
        &mut server,
        start_time,
        daemon_shutdown.clone(),
        args.daemon,
    );
    // Explicit denying seam until the real browser backend/registry/public
    // origin composition root is supplied. No bind-address origin inference.
    register_browser_viewer_handlers(&mut server);
    server.register_terminal_handlers(terminal_source.clone());

    // OAuth state: restore from vault if chatgpt provider exists
    let oauth_vault = auth_bundle.auth_ctx.shared_token_mgr.clone();
    let oauth_state: alephcore::gateway::handlers::oauth::SharedOAuthState = {
        use alephcore::gateway::handlers::oauth::restore_from_vault;
        let restored = restore_from_vault(&*app_config_for_oauth.read().await, &oauth_vault);
        if restored.is_some() && !args.daemon {
            println!("OAuth: restored Codex token from vault");
        }
        Arc::new(tokio::sync::RwLock::new(restored))
    };
    register_oauth_handlers(
        &mut server,
        &oauth_state,
        &app_config_for_oauth,
        &oauth_vault,
        args.daemon,
    );

    // Codex/ChatGPT OAuth token self-heal. The access token expires after ~1h;
    // without this a long task that crosses that boundary dies on a stale-token
    // 401. Proactive: a background loop refreshes before expiry and hot-swaps
    // the live provider. Reactive: the global is read by the dispatch retry path
    // to refresh-and-retry on a `token_expired` error. Only when the chatgpt
    // provider is configured and the live registry exists.
    if let Some(registry) = agent_result.multi_registry.clone() {
        let has_chatgpt = app_config_for_oauth
            .read()
            .await
            .providers
            .contains_key("chatgpt");
        if has_chatgpt {
            use alephcore::gateway::codex_token_refresher::CodexTokenRefresher;
            let refresher = Arc::new(CodexTokenRefresher::new(
                oauth_state.clone(),
                app_config_for_oauth.clone(),
                oauth_vault.clone(),
                registry,
                codex_named_route,
            ));
            // Written fully qualified, like the `decline_global` in this gate's
            // `else` arm two lines below and like every other conditional
            // capability install in this file. `set_global` is a name TWO
            // modules own (`codex_token_refresher` and
            // `gateway::security::shared_token`), and
            // `census::no_conditional_capability_install_is_silent` groups
            // install sites by the path written here — an unqualified call
            // makes those two indistinguishable to it.
            alephcore::gateway::codex_token_refresher::set_global(refresher.clone());
            refresher.spawn_background();
            if !args.daemon {
                println!("OAuth: Codex token auto-refresh enabled");
            }
        } else {
            alephcore::gateway::codex_token_refresher::decline_global(
                "no `chatgpt` provider is configured, so there is no Codex OAuth \
                 token to refresh. Add a `[providers.chatgpt]` section to enable \
                 the hourly self-heal.",
            );
        }
    } else {
        alephcore::gateway::codex_token_refresher::decline_global(
            "no live provider registry was built this boot (no provider is \
             configured), so there is nothing to hot-swap a refreshed Codex \
             token into.",
        );
    }

    // Background health prober for circuit-open providers (LiteLLM/Bifrost
    // parity).
    alephcore::gateway::health_prober::spawn_background(
        app_config_for_oauth.clone(),
        oauth_vault.clone(),
    );

    if let Some(ref wm) = workspace_manager {
        register_workspace_handlers(
            &mut server,
            wm,
            agent_result.agent_registry.as_ref(),
            &event_bus,
            args.daemon,
        );
    }

    // Project rooms (~/.aleph/data/projects.db). One shared connection for the
    // whole process. `migrate()` creates the schema, adopts a pre-P2
    // `projects.json` catalogue once, and publishes the roster projection that
    // every visibility predicate reads. Degrade, never panic: a store that
    // cannot migrate leaves the roster empty, which fails closed (no member
    // sees any room) rather than open.
    let project_store = alephcore::projects::ProjectStore::shared();
    if let Err(e) = project_store.migrate() {
        if !args.daemon {
            eprintln!("Warning: Project store migration failed: {e}. Project rooms disabled.");
        }
        tracing::warn!(error = %e, "project store migration failed; rooms will be unavailable");
    }
    // Rooms created before P1 carry no `scope_id`, which reads as "org-era
    // personal session" — so the room's own conversation was invisible to every
    // member of its roster. Runs after `migrate()` (the roster projection has
    // to exist) and before any handler is reachable, so no request observes the
    // half-migrated state. Idempotent; a second boot reports every row as
    // already stamped and says nothing.
    let backfill = alephcore::projects::backfill_legacy_room_attribution(
        &project_store,
        session_store.as_ref(),
    )
    .await;
    if !backfill.is_quiet() {
        tracing::info!(
            scanned = backfill.scanned,
            stamped = backfill.stamped,
            already = backfill.already_stamped,
            unparseable = backfill.unparseable,
            failed = backfill.failed,
            "legacy room attribution backfill"
        );
    }

    // Start after event subscribers and project attribution are ready.
    if let Some(dispatcher) = agent_result.team_dispatcher.clone() {
        dispatcher.spawn_loop();
        if !args.daemon {
            println!("  Team dispatcher started");
        }
    }

    // Taken before the mutable borrow below: `handle_bind` needs it to
    // invalidate the ownership cache for every session row it rescopes.
    let event_visibility = server.event_visibility().clone();
    register_projects_handlers(
        &mut server,
        &project_store,
        &auth_bundle.security_store,
        &event_bus,
        &session_store,
        &event_visibility,
        args.daemon,
    );

    // Cross-platform directory-browse RPCs that back the Panel's
    // `<DirectoryBrowser />`. Gated by `[projects].allowed_roots` (default
    // `["~"]`) so every channel — Tauri webview, localhost web, remote
    // Tailnet web — picks the *server's* directories, not its own laptop.
    register_fs_handlers(&mut server, &app_config, args.daemon);

    // Agent management (agent_manager created earlier for tool config sharing).
    // The runtime-sync context closes the TOML ↔ runtime-registry split:
    // agents.create hot-registers, agents.delete evicts + clears bindings —
    // without it both only take effect at next boot.
    let agents_runtime_ctx = match (&agent_result.agent_registry, &workspace_manager) {
        (Some(registry), Some(wm)) => Some(Arc::new(
            alephcore::gateway::handlers::agents::AgentsRuntimeCtx {
                registry: Arc::clone(registry),
                session_store: session_store.clone(),
                config: app_config.clone(),
                env_store: Arc::clone(wm),
            },
        )),
        _ => None,
    };
    register_agents_handlers(&mut server, &agent_manager, &event_bus, agents_runtime_ctx);

    // Wire the event bus into the global slot read by the team dispatcher's
    // member-run path, so member runs fan out to team.<id>.*. Mirrors the
    // origin_fanout::set_channel_registry injection in start/builder/subsystems.rs.
    alephcore::gateway::event_emitter::team_fanout::set_team_event_bus(event_bus.clone());

    // MCP server management — only when the manager actor spawned. The handle
    // was created above next to the tool bridge.
    if let Some(ref h) = mcp_handle {
        alephcore::hub::official_mcp::migrate_legacy_preset_servers(h).await;
        register_mcp_handlers(&mut server, h);
        register_mcp_config_handlers(
            &mut server,
            h,
            auth_bundle.auth_ctx.shared_token_mgr.clone(),
            event_bus.clone(),
        );
        if !args.daemon {
            println!("  MCP management handlers registered (mcp.*)");
        }
    }

    // Unified Extensions Hub — `extensions.*` façade over MCP/plugins/skills,
    // backed by a local rusqlite catalog cache opened at ~/.aleph.
    {
        let catalog_path = alephcore::discovery::aleph_home_dir()
            .map(|d| d.join("hub_catalog.db"))
            .unwrap_or_else(|_| std::path::PathBuf::from("hub_catalog.db"));
        match alephcore::hub::cache::CatalogCache::open(&catalog_path) {
            Ok(cache) => {
                let cache = std::sync::Arc::new(cache);
                register_extensions_handlers(&mut server, mcp_handle.clone(), cache.clone());

                let aleph_hub =
                    std::sync::Arc::new(alephcore::hub::catalog_client::AlephHubCatalog::new(
                        alephcore::hub::catalog_client::ALEPH_HUB_ID,
                        alephcore::hub::catalog_client::ALEPH_HUB_NAME,
                        alephcore::hub::catalog_client::ALEPH_HUB_URL,
                        alephcore::hub::types::TrustTier::Verified,
                    ));

                // Independently-built MarketplaceManager for the install backend
                // (SHA256 verification + atomic copy). Separate from the catalog
                // sync — the catalog comes from the Hub; installs still route
                // through the marketplace for local plugin installs.
                use alephcore::extension::marketplace::types::MarketplaceConfig;
                let marketplace_configs: std::collections::HashMap<String, MarketplaceConfig> = {
                    let cfg = app_config.read().await;
                    alephcore::extension::marketplace::configs_from_entries(
                        &cfg.plugin_marketplaces,
                    )
                };

                // Trust-gated install façade: extensions.disclosure/.configure/.install.
                // Reuses the same marketplace configs (SHA256 + atomic copy) and the
                // vault for per-server secret storage.
                let marketplace = std::sync::Arc::new(
                    alephcore::extension::marketplace::MarketplaceManager::new(
                        marketplace_configs,
                        None,
                    ),
                );
                register_extensions_install_handlers(
                    &mut server,
                    mcp_handle.clone(),
                    cache.clone(),
                    auth_bundle.auth_ctx.shared_token_mgr.clone(),
                    marketplace,
                );
                {
                    let aleph_hub = aleph_hub.clone();
                    let cache = cache.clone();
                    tokio::spawn(async move {
                        let mut tick =
                            tokio::time::interval(std::time::Duration::from_secs(6 * 60 * 60));
                        loop {
                            tick.tick().await;
                            let report = aleph_hub.sync_into(&cache).await;
                            tracing::info!(
                                synced = report.synced,
                                failed = ?report.failed,
                                generated_at = ?report.generated_at,
                                "extensions catalog sync"
                            );
                        }
                    });
                }
                if !args.daemon {
                    println!("  Extensions hub handlers registered (extensions.*)");
                }
            }
            Err(e) => tracing::warn!("Failed to open hub catalog cache: {e}"),
        }
    }

    // The WS event-delivery loop needs the team handle on ITS OWN condition:
    // `team.<id>.*` frames carry team chat bodies and are published as raw
    // `{topic,data}` strings, so `event_visibility` resolves them to a team
    // OWNER rather than to a session (see that module's doc), and `teams: None`
    // DENIES every connection, operator included.
    //
    // The producer of those frames — the `teams.chat.send` registration driving
    // `GroupChatBroadcaster` / `publish_team_event`, in
    // `builder/agent_init/mod.rs` — is gated on `team_store` ALONE, so the
    // resolver is gated on `team_store` alone too. It must never be widened to
    // also require `coord_task_store`: that is a different database
    // (`coord.db` vs `teams.db`) whose failure to open is a supported
    // warn-and-continue degraded boot, and on that path team chat would keep
    // publishing frames that every connection silently denies, with no error
    // and no log line anywhere. Pinned by `event_visibility.rs`'s
    // `the_team_resolver_gate_is_no_narrower_than_its_frame_producers_gate`.
    if let Some(ref ts) = agent_result.team_store {
        server.set_team_store(ts.clone());
    }

    // The deactivation freeze's fifth leg (round 11, N2) reaches team tasks
    // through this slot — the same two-store condition as the handlers below,
    // but over the UNSCOPED team store: the freeze must see every team the
    // deactivated principal owns, not the teams visible to the admin running
    // it (`TeamStoreHandles::unscoped`, sealed into `TeamTaskStores`).
    let background_team_stores = agent_result.background_team_stores.clone();
    if let Some(stores) = background_team_stores {
        alephcore::teams::install_background_stores(stores);
    } else {
        alephcore::teams::decline_background_stores(
            "the team store or the coordination-task store did not open at boot (see the \
             warning `register_agent_handlers` logged), so a deactivation cannot pause the \
             principal's team tasks and `users.get` cannot count them",
        );
    }

    // Team management (team store created inside register_agent_handlers).
    // `register_teams_handlers` genuinely needs both stores, so it — unlike the
    // resolver above — stays under the two-store condition.
    if let (Some(ref ts), Some(ref cs)) = (&agent_result.team_store, &agent_result.coord_task_store)
    {
        register_teams_handlers(
            &mut server,
            ts,
            cs,
            agent_result.event_store.as_ref(),
            agent_result.snapshot_store.as_ref(),
            agent_result.state_db.as_ref(),
            agent_result.artifact_store.as_ref(),
            agent_result.message_store.clone(),
            Some(Arc::clone(&agent_manager)),
            &event_bus,
            &auth_bundle.security_store,
        );
    }

    register_graph_handlers(&mut server, &memory_runtime);

    // Identity handlers operate on the default agent's identity files
    // (`~/.aleph/agents/{id}/SOUL.md` …) — the single source of truth shared
    // with the `self_config` LLM tool and injected into the prompt each turn.
    let identity_ctx: alephcore::gateway::handlers::identity::SharedIdentityCtx = Arc::new(
        alephcore::gateway::handlers::identity::IdentityHandlerContext::new(
            default_agent_id.clone(),
        ),
    );
    register_identity_handlers(&mut server, &identity_ctx);

    // Initialize A2A subsystem (if enabled)
    {
        let app_cfg = app_config_for_channels.read().await;
        let a2a_config = app_cfg.a2a.clone();
        drop(app_cfg);

        if a2a_config.enabled {
            use alephcore::a2a::adapter::auth::TieredAuthenticator;
            use alephcore::a2a::adapter::client::A2AClientPool;
            use alephcore::a2a::adapter::server::A2AServerState;
            use alephcore::a2a::adapter::server::{AgentLoopBridge, StreamHub, TaskStore};
            use alephcore::a2a::port::authenticator::A2AAuthenticator;
            use alephcore::a2a::port::{A2AMessageHandler, A2AStreamingHandler};
            use alephcore::a2a::service::{CardBuilder, CardRegistry, NotificationService};
            use alephcore::a2a::sub_agent::A2ASubAgent;

            // 1. Create server-side components. The notification service is
            // created first and injected into the StreamHub so every task
            // status/artifact broadcast also fans out to push-notification
            // webhooks (previously `notify_*` had no caller — dead code).
            // The operator's `[security.ssrf]` policy is passed in: the
            // webhook URL is operator- or client-supplied, so it must be
            // checked against the same host lists as every other outbound
            // request instead of the permissive built-in default.
            let notification = Arc::new(NotificationService::with_ssrf_policy(
                webhook_ssrf_policy.clone(),
            ));
            let task_store = Arc::new(TaskStore::new());
            let stream_hub: Arc<dyn A2AStreamingHandler> = Arc::new(StreamHub::with_notification(
                task_store.clone(),
                notification.clone(),
            ));

            // 2. Create bridge (needs execution adapter + agent registry)
            if let (Some(exec_adapter), Some(registry)) = (
                &agent_result.execution_adapter,
                &agent_result.agent_registry,
            ) {
                let bridge = Arc::new(AgentLoopBridge::new(
                    registry.clone(),
                    exec_adapter.clone(),
                    task_store.clone(),
                    stream_hub.clone(),
                ));
                startup_resources.install_a2a_bridge(bridge.clone());
                let message_handler: Arc<dyn A2AMessageHandler> = bridge;

                // 3. Create authenticator
                let authenticator: Arc<dyn A2AAuthenticator> = Arc::new(TieredAuthenticator::new(
                    a2a_config.server.security.local_bypass,
                    a2a_config.server.security.tokens.clone(),
                ));

                // 4. Build agent card
                let card = CardBuilder::build(&a2a_config.server, &format!("{addr}"));

                // 5. Build A2AServerState and set on server (shares the same
                // notification service the StreamHub fans out to)
                let a2a_server_state = Arc::new(A2AServerState {
                    task_manager: task_store,
                    message_handler,
                    streaming: stream_hub,
                    authenticator,
                    notification,
                    card,
                });
                server.set_a2a_state(a2a_server_state);

                let card_registry =
                    Arc::new(CardRegistry::with_ssrf_policy(webhook_ssrf_policy.clone()));
                card_registry.load_from_config(&a2a_config).await;
                let client_pool =
                    Arc::new(A2AClientPool::with_ssrf_policy(webhook_ssrf_policy.clone()));
                let a2a_sub_agent = Arc::new(
                    A2ASubAgent::new(card_registry.clone(), client_pool.clone())
                        .with_raw_memory_writer(raw_store.clone())
                        .with_capture_registry(agent_result.memory_ext_registry.clone())
                        .with_memory_runtime(Arc::downgrade(&memory_runtime))
                        .with_capability_facade(&projection_host.facade()),
                );
                startup_resources.install_a2a_registry(card_registry.clone());
                startup_resources.install_a2a_worker(
                    alephcore::a2a::capability::mount_remote_agents(
                        &projection_host,
                        ownership_tree.clone(),
                        card_registry.clone(),
                        a2a_sub_agent.clone(),
                    )
                    .await,
                );

                if let Some(ref handle) = a2a_tool_handle {
                    handle.store(Some(Arc::new(alephcore::builtin_tools::A2AToolDeps {
                        sub_agent: a2a_sub_agent.clone(),
                        card_registry: card_registry.clone(),
                    })));
                    tracing::info!("A2A outbound tools wired (a2a_delegate, a2a_agents)");
                } else {
                    tracing::warn!("A2A enabled but tool handle missing — a2a_* tools unavailable");
                }

                // 11. One-shot startup card refresh: upgrade config agents'
                // placeholder cards to their real Agent Cards in the
                // background. Non-blocking — never delays startup.
                startup_resources.install_a2a_worker(alephcore::a2a::service::spawn_card_refresh(
                    card_registry.clone(),
                ));

                // 12. Optional periodic agent health monitor (opt-in via
                // `a2a.health_check_interval_secs`). Probes registered agents
                // on an interval and keeps their `health` field current so
                // explicit agent resolution can avoid unreachable agents.
                let health_interval = a2a_config.health_check_interval_secs;
                if health_interval > 0 {
                    startup_resources.install_a2a_worker(
                        alephcore::a2a::service::spawn_health_monitor(
                            card_registry.clone(),
                            client_pool.clone(),
                            std::time::Duration::from_secs(health_interval),
                        ),
                    );
                    tracing::info!(
                        interval_secs = health_interval,
                        "A2A agent health monitor enabled"
                    );
                }

                if !args.daemon {
                    println!("A2A protocol: enabled");
                    println!("  - Agent Card: /.well-known/agent-card.json");
                    println!("  - RPC:        /a2a/rpc (A2A 0.3 and 1.0)");
                    println!("  - Legacy RPC: /a2a (sync), /a2a/stream (SSE)");
                    println!();
                }
            } else {
                let reason = match (
                    agent_result.execution_adapter.is_some(),
                    agent_result.agent_registry.is_some(),
                ) {
                    (false, false) => "no execution adapter or agent registry is available",
                    (false, true) => "no execution adapter is available",
                    (true, false) => "no agent registry is available",
                    (true, true) => "the A2A dependencies are unavailable",
                };
                tracing::warn!(
                    reason = %reason,
                    "A2A is enabled but unavailable; the A2A server cannot start and outbound tools cannot be wired"
                );
                if !args.daemon {
                    println!("A2A: unavailable ({reason})");
                    println!();
                }
            }
        } else if !args.daemon {
            println!("A2A protocol: disabled (set [a2a] enabled = true in config)");
            println!();
        }
    }

    // Phase 3b Task 13: spawn SkillWatcher for markdown-skill hot reload.
    //
    // On every SKILL.md change under ~/.aleph/skills/, the watcher reloads
    // the affected tools and registers them into the shared markdown-skill
    // server. The per-request registry build in `run_loop/inner.rs` snapshots
    // that server, so the next turn simply has the reloaded tool — there is no
    // revision counter to poll (the source that polled one never delivered its
    // tools to anybody).
    {
        if let Ok(skills_dir) = alephcore::utils::paths::get_skills_dir() {
            if skills_dir.exists() {
                use alephcore::tools::markdown_skill::{
                    ReloadCallback, SkillWatcher, SkillWatcherConfig,
                };
                match SkillWatcher::new(&skills_dir, SkillWatcherConfig::default()) {
                    Ok(watcher) => {
                        let callback: ReloadCallback = std::sync::Arc::new(
                            |tools: Vec<alephcore::tools::markdown_skill::MarkdownCliTool>| {
                                // Spawn an async task to avoid blocking the sync callback thread.
                                tokio::spawn(async move {
                                    let server = alephcore::gateway::handlers::markdown_skills::markdown_skills_server();
                                    for tool in tools {
                                        // Publish into the markdown-skill owner first
                                        // so the canonical `ToolHandlerRegistry` reflects
                                        // the reload. The owner lock is a std Mutex —
                                        // acquire + install + drop must complete before
                                        // any `.await` so no lock is held across await.
                                        let tool_for_owner: Arc<
                                            dyn alephcore::tools::AlephToolDyn,
                                        > = Arc::new(tool.clone());
                                        if let Err(e) =
                                            alephcore::tools::markdown_skill::markdown_skill_registry_owner()
                                                .lock()
                                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                                .install_or_replace(tool_for_owner)
                                        {
                                            tracing::warn!(
                                                error = %e,
                                                "markdown_skill registry owner install_or_replace failed (skill watcher reload)"
                                            );
                                        }
                                        server.replace_tool(tool).await;
                                    }
                                });
                                Ok(())
                            },
                        );
                        tokio::spawn(watcher.run(skills_dir.clone(), callback));
                        if !args.daemon {
                            println!(
                                "Skill watcher: hot-reload active ({})",
                                skills_dir.display()
                            );
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "skill watcher disabled: could not watch skills dir");
                    }
                }
            }
        }
    }

    // Watcher Wiring Cycle: connect the previously-dead `ExtensionWatcher`
    // (notify-debouncer-full over ~/.claude/ and ~/.aleph/) into the running
    // server. Detects edits to commands/agents/plugins/hooks.json files and
    // hot-reloads via the cheapest correct path (sync_user_hooks for hooks,
    // full reload for everything else). SKILL.md changes are deferred to the
    // SkillWatcher above so we don't double-fire.
    if let Some(em) = alephcore::extension::try_extension_manager() {
        use alephcore::extension::watcher::{ExtensionChangeEvent, ExtensionChangeType};
        let bus = event_bus.clone();
        let sink = tools_changed_sink.clone();
        let cb: Box<dyn Fn(ExtensionChangeEvent) + Send + Sync> =
            Box::new(move |ev: ExtensionChangeEvent| {
                let kind = match ev.change_type {
                    ExtensionChangeType::Skill => "skill",
                    ExtensionChangeType::Command => "command",
                    ExtensionChangeType::Agent => "agent",
                    ExtensionChangeType::Plugin => "plugin",
                    ExtensionChangeType::HooksConfig => "hooks",
                    ExtensionChangeType::Unknown => "unknown",
                };
                let paths: Vec<String> = ev
                    .changed_paths
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect();
                let topic = alephcore::gateway::TopicEvent::new(
                    "extension.reloaded",
                    serde_json::json!({
                        "kind": kind,
                        "paths": paths,
                        "timestamp": chrono::Utc::now().to_rfc3339(),
                    }),
                );
                if let Err(e) = bus.publish_json(&topic) {
                    tracing::warn!(error = %e, "Failed to publish extension.reloaded event");
                }
                // Plugin/skill/agent/command edits also reshape the tool
                // catalog. Hooks-only edits don't, but the watcher routes
                // those through a separate path and never lands here.
                if !matches!(ev.change_type, ExtensionChangeType::HooksConfig) {
                    sink.publish(
                        "extension",
                        serde_json::json!({"kind": kind, "paths": paths}),
                    );
                }
            });
        match em.start_watcher(Some(cb)).await {
            Ok(()) => {
                if !args.daemon {
                    println!(
                        "Extension watcher: hot-reload active (commands/agents/plugins/hooks.json)"
                    );
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "extension watcher disabled");
            }
        }
    }

    // PR-1 / BIN-R4-02: timer-loop JoinHandles declared in the outer scope so
    // the orderly-shutdown section at the bottom of start_server can await
    // them after `request_shutdown()`. Without the handles, the spawns
    // were detached: setting the flag did not wait for the loops to wind
    // down, so any future teardown between request_shutdown and runtime
    // drop raced against the still-running loop.
    let mut cron_timer_handle: Option<tokio::task::JoinHandle<()>> = None;
    let mut heartbeat_timer_handle: Option<tokio::task::JoinHandle<()>> = None;

    // The channel cell and the delivery engine the cron and heartbeat loops
    // share, declared where BOTH can see them.
    //
    // BIN-R4-13 said "declare the engine ONCE outside the cron-only block so
    // the heartbeat block can reuse the same `Arc`" and then declared it
    // *inside* that block. It read as correct only because the same change
    // left `Some(tokio::spawn(async move {` closed with `});` instead of
    // `}));`, which swallowed the whole rest of the function into the cron
    // closure — so the binary never compiled at all and the scope error was
    // never reached. Both halves are fixed here: the delimiter, and the scope
    // the comment always described.
    //
    // Built unconditionally: it is three `Arc::new` registrations with no I/O,
    // so paying for it when neither loop runs is cheaper than the second
    // structurally-identical engine this replaces.
    let task_channel_cell: alephcore::tasks::shared::targets::ChannelRegistryCell = agent_result
        .channel_registry_cell
        .clone()
        .unwrap_or_else(|| Arc::new(tokio::sync::OnceCell::new()));
    let delivery_engine_shared = build_task_delivery_engine(
        task_channel_cell.clone(),
        raw_store.clone(),
        webhook_ssrf_policy.clone(),
    );

    // Spawn cron timer loop (after agent handlers, so AgentRegistry is populated)
    if let Some(ref cron_svc) = cron_service {
        if let (Some(ref exec_adapter), Some(ref registry)) = (
            &agent_result.execution_adapter,
            &agent_result.agent_registry,
        ) {
            let cron_state = {
                let guard = cron_svc.lock().await;
                guard.state().clone()
            };

            // The shared cell from above. ChannelRegistry is initialized after
            // this point; the cell is populated at line ~950. Sharing it with
            // the heartbeat side also removes a real divergence: when
            // `agent_result.channel_registry_cell` is `None`, two
            // `unwrap_or_else` calls minted two *different* empty cells.
            // Fire-time owner authority is not threaded here: the executor
            // asks `scope::authority::resolve`, which reads the users store
            // boot installed right after `initialize_vault`.
            let executor_fn = build_cron_executor_fn(
                Arc::clone(exec_adapter),
                Arc::clone(registry),
                task_channel_cell.clone(),
                // D2: thread the cron-default iteration cap so each job's
                // RunRequest carries it as max_iterations_override.
                cron_state.config.default_max_iterations,
            );
            // Route cron failure alerts through the shared delivery engine so
            // Webhook / Memory alert targets work (not just Gateway) — the
            // same `Arc` the heartbeat loop uses below.
            let cron_delivery_engine = delivery_engine_shared.clone();
            let alert_dispatcher_fn =
                alephcore::tasks::cron::executor::build_cron_alert_dispatcher_fn(
                    cron_delivery_engine,
                );

            let cron_config = cron_state.config.clone();
            let cron_svc_handle = cron_svc.clone();
            cron_timer_handle = Some(tokio::spawn(async move {
                // Run startup catchup before entering the timer loop
                match run_startup_catchup(
                    &cron_state.store,
                    cron_state.clock.as_ref(),
                    cron_config.max_missed_jobs_per_restart,
                    cron_config.catchup_stagger_ms,
                )
                .await
                {
                    Ok(report) => {
                        if report.stale_markers_cleared > 0
                            || report.immediate_count > 0
                            || report.deferred_count > 0
                        {
                            tracing::info!(
                                stale_cleared = report.stale_markers_cleared,
                                immediate = report.immediate_count,
                                deferred = report.deferred_count,
                                "Cron startup catchup complete"
                            );
                        }
                    }
                    Err(e) => tracing::error!("Cron startup catchup failed: {}", e),
                }
                // Start timer loop (runs until shutdown). D4: pass the
                // alert dispatcher so failure alerts produced by phase3
                // are actually delivered instead of dropped on the floor.
                // Also pass the scheduler-tick change emitter so scheduled-run
                // writebacks push CronJobChanged to the panel (it dropped
                // polling and relies on push).
                let change_emitter = {
                    let guard = cron_svc_handle.lock().await;
                    guard.change_emitter()
                };
                run_timer_loop(
                    cron_state,
                    executor_fn,
                    Some(alert_dispatcher_fn),
                    change_emitter,
                )
                .await;
            }));

            if !args.daemon {
                println!("Cron timer loop: started");
            }
        } else if !args.daemon {
            println!("Cron timer loop: skipped (no execution adapter)");
        }
    }

    // Spawn heartbeat timer loop (after agent handlers, so AgentRegistry is populated)
    if let Some(ref hb_svc) = heartbeat_service {
        if let (Some(ref exec_adapter), Some(ref registry), Some(ref tool_reg)) = (
            &agent_result.execution_adapter,
            &agent_result.agent_registry,
            &agent_result.tool_registry,
        ) {
            use alephcore::tasks::heartbeat::dedup::{init_dedup_schema, DedupEngine};
            use alephcore::tasks::heartbeat::executor::DefaultHeartbeatAdapter;
            use alephcore::tasks::heartbeat::probe::DefaultProbeExecutor;
            use alephcore::tasks::heartbeat::service::timer::{run_heartbeat_loop, TickContext};

            let (hb_state, hb_wake, hb_change_emitter) = {
                let guard = hb_svc.lock().await;
                (
                    guard.state().clone(),
                    guard.wake_queue().clone(),
                    guard.change_emitter(),
                )
            };

            // Open a dedicated connection for the DedupEngine (separate from the HeartbeatStore
            // connection to avoid lock contention). Falls back to a no-op engine on failure.
            let dedup_engine: Arc<DedupEngine> = {
                let data_dir_opt = match alephcore::utils::paths::get_data_dir() {
                    Ok(dir) => Some(dir),
                    Err(e) => {
                        if !args.daemon {
                            eprintln!(
                                "Warning: Failed to resolve data directory for heartbeat DB ({e}), dedup disabled."
                            );
                        }
                        tracing::warn!(error = %e, "Failed to resolve data directory; DedupEngine disabled");
                        None
                    }
                };
                match data_dir_opt {
                    Some(data_dir) => {
                        let hb_db_path = data_dir.join("heartbeat.db");
                        match alephcore::utils::sqlite_open::open_sqlite_safe(&hb_db_path) {
                            Ok(conn) => {
                                // Schema should already exist (created by HeartbeatStore::open above),
                                // but we call init here defensively.
                                if let Err(e) = init_dedup_schema(&conn) {
                                    tracing::warn!("Failed to init dedup schema: {}", e);
                                }
                                let dedup_conn = Arc::new(tokio::sync::Mutex::new(conn));
                                Arc::new(DedupEngine::from_runtime(
                                    hb_state.config.dedup.clone(),
                                    dedup_conn,
                                    memory_runtime.clone(),
                                ))
                            }
                            Err(e) => {
                                if !args.daemon {
                                    eprintln!(
                                        "Warning: DedupEngine could not open heartbeat DB ({e}), dedup disabled."
                                    );
                                }
                                Arc::new(DedupEngine::noop(hb_state.config.dedup.clone()))
                            }
                        }
                    }
                    None => Arc::new(DedupEngine::noop(hb_state.config.dedup.clone())),
                }
            };

            // The one delivery engine, with all targets registered, so
            // heartbeat L2 results actually reach the user (H2) instead of
            // hitting the "target not registered" path. Shared with the cron
            // alert path — a second engine would drift the moment a delivery
            // target is added to one and not the other.
            let delivery_engine = delivery_engine_shared.clone();

            let tick_ctx = Arc::new(TickContext {
                probe_executor: Arc::new(DefaultProbeExecutor::new(Arc::clone(tool_reg))),
                adapter: Arc::new(DefaultHeartbeatAdapter::new(
                    Arc::clone(exec_adapter),
                    Arc::clone(registry),
                )),
                delivery: delivery_engine,
                dedup: dedup_engine,
                job_timeout_secs: hb_state.config.job_timeout_secs,
                change_emitter: hb_change_emitter,
            });

            heartbeat_timer_handle = Some(tokio::spawn(async move {
                run_heartbeat_loop(hb_state, hb_wake, tick_ctx).await;
            }));

            if !args.daemon {
                println!("Heartbeat timer loop: started");
            }
        } else if !args.daemon {
            println!("Heartbeat timer loop: skipped (no execution adapter)");
        }
    }

    // Spawn the task-history reaper daemon.
    //
    // Periodically deletes old rows from `cron_job_runs` and `heartbeat_runs`
    // honouring each subsystem's `history_retention_days`. Idempotent at the
    // process level (singleton-guarded). Dedup-table cleanup is deferred — its
    // owning `DedupEngine` lives inside the heartbeat-timer scope above and
    // would need lifting before the reaper can reach it; the unwired
    // `DedupEngine::cleanup` API stays in place for the future hookup.
    {
        let (reaper_cfg, cron_retention_days) = {
            let app_cfg = app_config.read().await;
            (
                app_cfg.tasks_reaper.clone(),
                app_cfg.cron.history_retention_days,
            )
        };
        let mut subs: Vec<Arc<dyn alephcore::tasks::shared::reaper::HistoryReap>> = Vec::new();
        if let Some(ref svc) = cron_service {
            subs.push(Arc::new(
                alephcore::tasks::shared::reaper::CronHistoryReaper(svc.clone()),
            ));
            // Reap the per-run session directories isolated cron runs leave
            // behind, on the same retention horizon as the run-history rows.
            subs.push(Arc::new(
                alephcore::tasks::shared::reaper::CronSessionReaper {
                    store: session_store.clone(),
                    retention_days: cron_retention_days,
                },
            ));
        }
        if let Some(ref svc) = heartbeat_service {
            subs.push(Arc::new(
                alephcore::tasks::shared::reaper::HeartbeatHistoryReaper(svc.clone()),
            ));
        }
        if subs.is_empty() {
            if !args.daemon {
                println!("Task reaper: skipped (no task subsystems enabled)");
            }
        } else {
            // `aleph-server` does not yet expose a unified shutdown watch channel
            // (subsystems poll their own `is_shutdown` flags). Park the receiver
            // on a never-signalled channel so the reaper relies on tokio runtime
            // teardown to stop — exactly what the cron/heartbeat timer loops do.
            let (_keep_tx, rx) = tokio::sync::watch::channel(false);
            // Leak the sender so the watch channel stays open for the lifetime
            // of the process; dropping it would cause `shutdown.changed()` to
            // fire spuriously inside the reaper's `select!` arm.
            Box::leak(Box::new(_keep_tx));
            let _ = alephcore::tasks::shared::reaper::spawn_task_reaper(reaper_cfg, subs, rx);
            if !args.daemon {
                println!("Task reaper: started");
            }
        }
    }

    // The two desktop daemon-consumer reporters (presence broadcaster,
    // mic-level meter) were spawned here until 2026-08-09. Both are gone —
    // see `alephcore::tasks` for why — which also removes the only boot path
    // that built the per-OS desktop platform eagerly at start-up.

    // Boot-scan: ProjectionReconciler (display back-fill + split-epoch heal)
    // THEN ResumeCoordinator (agent re-execution), in one ordered detached
    // task so back-filled old rows are appended before re-trigger appends new
    // ones (the file backend's get_history returns append order), and so a
    // forked child the routing table never learned is registered before the
    // resume pass reads its open run. The reconciler runs unconditionally;
    // only re-trigger is gated by [resume] enabled. Detached — boot is NOT
    // blocked on it.
    {
        let app_cfg = app_config_for_channels.read().await;
        let resume_cfg = app_cfg.resume.clone();
        let busy_queue_execution_cfg = app_cfg.execution.clone();
        drop(app_cfg);
        if let Some(event_store) = session_event_store_for_resume.clone() {
            let reconciler = alephcore::gateway::ProjectionReconciler::new(
                event_store.clone(),
                session_store_for_reconcile.clone(),
                message_projector.clone(),
                resume_cfg.max_age_secs,
                epoch_registrar_for_reconcile,
            );
            let resume_collaborators = (
                agent_result.execution_adapter.clone(),
                agent_result.agent_registry.clone(),
            );
            // The `agent_tasks` table, so the scan can adjudicate the rows
            // whose seed never reached the log (§8.2(b)). `None` on a
            // deployment without the resilience database — then no such row
            // exists and the coordinator's pass is a no-op.
            let state_db_for_resume = agent_result.state_db.clone();
            // The resumed run's owner/scope comes off this store's persisted
            // session row — see `ResumeCoordinator::stamp_persisted_scope`.
            let sessions_for_resume = session_store_for_reconcile.clone();
            // Live frames for the recovered run. Without a bus the resumed run
            // is visibly running (the run registry broadcasts that) yet emits
            // nothing and hands out no run_id, so no UI can follow or stop it.
            let bus_for_resume = event_bus.clone();
            // The MCP tool registry backs the resume pass's replay preparer
            // (§Phase 2B S4). Cloned before the spawn: the adapter needs its
            // own retained `Arc`, and this closure moves every capture.
            let tool_registry_for_replay = tool_registry_phase2.clone();
            tokio::spawn(async move {
                let rr = reconciler.reconcile_candidates().await;
                tracing::info!(
                    scanned = rr.scanned,
                    holes_filled = rr.holes_filled,
                    stamps_reapplied = rr.stamps_reapplied,
                    stamps_synthesized = rr.stamps_synthesized,
                    usage_rebilled = rr.usage_rebilled,
                    skipped_up_to_date = rr.skipped_up_to_date,
                    skipped_legacy = rr.skipped_legacy,
                    errored = rr.errored,
                    epochs_healed = rr.epochs_healed,
                    epoch_heal_skipped = rr.epoch_heal_skipped,
                    "ProjectionReconciler boot scan finished"
                );
                if let (Some(exec_adapter), Some(registry)) = resume_collaborators {
                    // Cloned up front: the coordinator constructor consumes
                    // the originals, and the busy-queue reinjection below
                    // needs the same two collaborators.
                    let reinject_adapter = exec_adapter.clone();
                    let reinject_registry = registry.clone();
                    let reinject_bus = bus_for_resume.clone();
                    let auto_scan = resume_cfg.enabled;
                    let coordinator = alephcore::gateway::ResumeCoordinator::new(
                        event_store,
                        resume_cfg,
                        exec_adapter,
                        registry,
                        sessions_for_resume,
                        bus_for_resume,
                    )
                    .with_replay_preparer(std::sync::Arc::new(
                        alephcore::orchestrator::harness_bridge::replay_adapter::ReplayAdapter::new(
                            tool_registry_for_replay,
                        ),
                    ));
                    let coordinator = std::sync::Arc::new(match state_db_for_resume {
                        Some(db) => coordinator.with_state_database(db),
                        None => coordinator,
                    });
                    // Published unconditionally, on purpose. `[resume] enabled`
                    // governs the automatic scan below; `agent.resume` /
                    // `aleph-server resume` are explicit operator requests and
                    // must stay reachable when auto-resume is off — that is the
                    // deployment that needs the manual verb most. Registering
                    // inside the `auto_scan` branch would be a handle installed
                    // under a narrower condition than its consumers, whose only
                    // symptom is a rejection that reads like a missing feature.
                    alephcore::gateway::set_global_resume_coordinator(coordinator.clone());

                    // Re-delivery of the messages that were parked in the
                    // busy-input lane when the previous process died. Not
                    // gated by `[resume] enabled`: that flag governs *run*
                    // resumption, while these are user-typed messages that
                    // never became runs. Split around the scan below: a
                    // survivor for a session the scan will visit re-enters the
                    // lane only after the scan has settled, because the
                    // engine's admission gate cannot see a resume still waiting
                    // on its `max_concurrent` permit and would admit the
                    // survivor first (`reinject_survivors` says what that
                    // costs); every other survivor re-enters at once.
                    let busy_queue_cfg =
                        alephcore::gateway::busy_queue::BusyQueueConfig::from_execution(
                            &busy_queue_execution_cfg,
                        );
                    let reinjected = if auto_scan {
                        // This scan is spawned before `initialize_inbound_router`
                        // publishes the channel-config snapshot; park until it is
                        // ready so `stamp_origin_identity` sees the per-channel deny
                        // layer instead of the fail-open miss default.
                        alephcore::gateway::channel_policy::wait_for_channel_config_snapshot(
                            std::time::Duration::from_secs(30),
                        )
                        .await;
                        let launch = coordinator.launch_resume().await;
                        let pending = launch.pending.clone();
                        // Read before `settle` consumes the launch: a scan
                        // that never walked (resume disabled, or the marker
                        // load failed — the coordinator has already logged
                        // which) settles to an EMPTY report, and a "finished
                        // scanned = 0" line for it would read that failure as
                        // an empty result.
                        let walked = launch.walked;
                        let scan = tokio::spawn(launch.settle());
                        let early = alephcore::gateway::busy_queue::durable::reinject_survivors(
                            reinject_adapter.clone(),
                            reinject_registry.clone(),
                            reinject_bus.clone(),
                            busy_queue_cfg,
                            &|k| !pending.contains(&k.to_key_string()),
                        )
                        .await;
                        match scan.await {
                            Ok(report) if walked => tracing::info!(
                                scanned = report.scanned,
                                resumed = report.resumed,
                                abandoned = report.abandoned,
                                skipped = report.skipped,
                                notified = report.notified,
                                "ResumeCoordinator boot scan finished"
                            ),
                            Ok(_) => tracing::debug!(
                                "ResumeCoordinator boot scan did not walk the marker log; \
                                 no report to print"
                            ),
                            // A scan task that did not settle has an UNKNOWN
                            // outcome — never an empty one: no `scanned = 0`
                            // line may stand in for it. The held-back
                            // survivors are still re-delivered below; dropping
                            // them would lose user messages, and a race with a
                            // resume still running is exactly what the
                            // busy-queue lane exists to absorb.
                            Err(e) => tracing::error!(
                                error = %e,
                                "ResumeCoordinator boot scan task did not settle; its report is unknown"
                            ),
                        }
                        let late = alephcore::gateway::busy_queue::durable::reinject_survivors(
                            reinject_adapter,
                            reinject_registry,
                            reinject_bus,
                            busy_queue_cfg,
                            &|k| pending.contains(&k.to_key_string()),
                        )
                        .await;
                        early + late
                    } else {
                        tracing::debug!(
                            "Resume coordinator: auto-scan disabled ([resume] enabled = false); \
                             on-demand resume still available"
                        );
                        // Not gated by `[resume] enabled` either, for the same
                        // reason as the survivors: a message that was lost
                        // before it was recorded (§8.2(b)) is not a run to
                        // resume. A disabled launch visits no candidate and
                        // walks no marker log; its `settle` still adjudicates
                        // the task rows and writes the lost-input notices.
                        let report = coordinator.launch_resume().await.settle().await;
                        if report.notified > 0 {
                            tracing::info!(
                                notified = report.notified,
                                "resume scan disabled; lost-input notices written"
                            );
                        } else {
                            tracing::debug!("resume scan disabled; no lost-input notice to write");
                        }
                        alephcore::gateway::busy_queue::durable::reinject_survivors(
                            reinject_adapter,
                            reinject_registry,
                            reinject_bus,
                            busy_queue_cfg,
                            &|_| true,
                        )
                        .await
                    };
                    if reinjected > 0 {
                        tracing::info!(
                            reinjected,
                            "Busy-queue: re-delivered messages queued before the restart"
                        );
                    }
                } else {
                    alephcore::gateway::decline_global_resume_coordinator(
                        "boot built no execution adapter or no agent registry — a \
                         deployment with no configured provider builds neither — \
                         so nothing can re-trigger an interrupted run. \
                         `agent.resume` and `aleph-server resume` report the \
                         feature unavailable.",
                    );
                }
            });
            if !args.daemon {
                println!("Projection reconciler + resume: boot scan spawned");
            }
        } else {
            // Different sentence from the one inside the spawn above: there the
            // collaborators were missing, here there is no event log to resume
            // FROM. Both end at the same absent handle and an `agent.resume`
            // rejection that reads like the feature not existing.
            alephcore::gateway::decline_global_resume_coordinator(
                "no session_events store was built, so there is no interrupted-run \
                 log to resume from — see the session-event-store decline for why \
                 the SQLite service could not be opened.",
            );
            if !args.daemon {
                println!("Projection reconciler + resume: skipped (no session event store)");
            }
        }
    }

    // Initialize GroupChat Orchestrator + Executor
    // (shared_orch and gc_executor are kept alive for both RPC handlers and InboundMessageRouter)
    let (shared_orch, gc_executor) = {
        let app_cfg = app_config_for_channels.read().await;
        let gc_config = app_cfg.group_chat.clone();
        let persona_configs = app_cfg.personas.clone();
        drop(app_cfg);

        let coordinator_visible = gc_config.coordinator_visible;
        let history_window_rounds = gc_config.history_window_rounds;
        let orchestrator = GroupChatOrchestrator::new(gc_config, &persona_configs);
        // Persistence: the session/turn tables in the state database were
        // never written because nothing ever handed the orchestrator or the
        // executor a database handle. `group_chat.history` still served the
        // in-memory session, so the feature looked alive.
        let orchestrator = match agent_result.state_db.clone() {
            Some(db) => orchestrator.with_database(db),
            None => orchestrator,
        };
        let shared_orch: alephcore::gateway::handlers::group_chat::SharedOrchestrator =
            Arc::new(tokio::sync::Mutex::new(orchestrator));

        // Create executor with default provider (if available)
        let gc_executor: Option<Arc<GroupChatExecutor>> = if can_create_provider_from_env() {
            create_provider_registry_from_env().ok().map(|reg| {
                // Env-only path: SingleProviderRegistry is immutable, so a
                // StaticDefault snapshot matches its semantics. Step 5
                // hot-reload only meaningfully applies when a multi-registry
                // exists (file-config webchat path).
                let snapshot = reg.default_provider();
                let handle: Arc<dyn alephcore::providers::DefaultProviderHandle> =
                    Arc::new(alephcore::providers::StaticDefault::new(snapshot));
                let mut executor = GroupChatExecutor::new(handle)
                    .with_coordinator_visible(coordinator_visible)
                    .with_history_window(history_window_rounds);
                // Persona provider overrides (`[group_chat.personas].provider`)
                // resolve against the shared multi-provider registry by name.
                // Without this handle the field was inert: the executor had no
                // registry to look in and every persona silently ran on the
                // default provider.
                if let Some(multi_registry) = agent_result.multi_registry.clone() {
                    executor = executor.with_provider_registry(multi_registry);
                }
                if let Some(db) = agent_result.state_db.clone() {
                    executor = executor.with_database(db);
                }
                Arc::new(executor)
            })
        } else {
            None
        };

        if let Some(ref executor) = gc_executor {
            register_group_chat_handlers(&mut server, &shared_orch, executor, args.daemon);
        } else if !args.daemon {
            println!("Group Chat: Disabled (requires ANTHROPIC_API_KEY or OPENAI_API_KEY)");
            println!();
        }

        (shared_orch, gc_executor)
    };

    // The pairing store was constructed up with the `users.*` registrations,
    // because `users.update`'s deactivation path revokes channel credentials
    // and must do so against this same instance.

    // Register channel pairing RPC handlers (uses same store as InboundMessageRouter)
    {
        use alephcore::gateway::handlers::pairing as pairing_handlers;

        /// The advertised `channel.pairing.*` surface, printed by the startup
        /// banner and cross-checked against the live registry below.
        ///
        /// It is one list rather than two because the two drifted: `list` and
        /// `reject` were advertised here (and in the webhook design doc) while
        /// never being registered, so the dispatcher answered
        /// `METHOD_NOT_FOUND` to anyone who followed the banner. `list` is not
        /// a convenience — the pairing code is delivered to the *stranger*
        /// (`inbound_router::permission::send_pairing_request`), so enumerating
        /// pending requests is the operator's only in-product way to learn one.
        const CHANNEL_PAIRING_METHODS: [(&str, &str); 5] = [
            (
                "channel.pairing.list",
                "List pending channel pairing requests",
            ),
            ("channel.pairing.approve", "Approve a channel sender"),
            ("channel.pairing.reject", "Reject a pending pairing request"),
            ("channel.pairing.approved", "List approved channel senders"),
            ("channel.pairing.revoke", "Revoke a channel sender"),
        ];

        let store = channel_pairing_store.clone();
        server
            .handlers_mut()
            .register("channel.pairing.list", move |req| {
                let store = store.clone();
                async move { pairing_handlers::handle_list(req, store).await }
            });

        let store = channel_pairing_store.clone();
        server
            .handlers_mut()
            .register("channel.pairing.reject", move |req| {
                let store = store.clone();
                async move { pairing_handlers::handle_reject(req, store).await }
            });

        let store = channel_pairing_store.clone();
        // The users store rides along so an approval can name the Aleph
        // principal this sender speaks as — the channel half of P0's identity
        // link, whose consumer (`inbound_router::executor`) has been live since
        // P1 with nothing producing for it.
        let approve_users = auth_bundle.security_store.clone();
        server
            .handlers_mut()
            .register("channel.pairing.approve", move |req| {
                let store = store.clone();
                let users = approve_users.clone();
                async move { pairing_handlers::handle_approve(req, store, users).await }
            });

        let store = channel_pairing_store.clone();
        server
            .handlers_mut()
            .register("channel.pairing.approved", move |req| {
                let store = store.clone();
                async move { pairing_handlers::handle_approved_list(req, store).await }
            });

        let store = channel_pairing_store.clone();
        server
            .handlers_mut()
            .register("channel.pairing.revoke", move |req| {
                let store = store.clone();
                async move { pairing_handlers::handle_revoke(req, store).await }
            });

        // Falsifiable: the banner claims these methods answer, so ask the
        // registry rather than restating the claim. The check runs even under
        // `--daemon`, where nothing is printed and a wiring bug would otherwise
        // be visible only as a caller's `METHOD_NOT_FOUND`.
        if !args.daemon {
            println!("Channel pairing methods:");
        }
        for (method, description) in CHANNEL_PAIRING_METHODS {
            let registered = server.handlers_mut().has_method(method);
            if !registered {
                tracing::error!(
                    "advertised RPC `{method}` is not registered - callers get METHOD_NOT_FOUND"
                );
            }
            if !args.daemon {
                if registered {
                    println!("  - {method:<25}: {description}");
                } else {
                    println!("  - {method:<25}: UNREGISTERED (wiring bug)");
                }
            }
        }
        if !args.daemon {
            println!();
        }
    }

    let app_config_snapshot = app_config_for_channels.read().await.clone();
    let channel_policy =
        Arc::new(alephcore::gateway::channel_policy::ChannelPolicyProjection::default());
    let (channel_registry, channel_delivery_store) = initialize_channels(
        &mut server,
        &app_config_snapshot,
        &app_config_for_channels,
        agent_result.tool_catalog.clone(),
        args.daemon,
        auth_bundle.auth_ctx.shared_token_mgr.clone(),
        full_config.gateway.delivery_queue.to_runtime(),
        full_config.gateway.send_retry.to_policy(),
        &channel_policy,
        Arc::clone(&ownership_tree),
        startup_resources,
    )
    .await;
    projection_host
        .mount_channels(channel_registry.clone())
        .await?;

    // ── HITL channel-backed approval & clarification wiring ─────────────
    // Now that `channel_registry` exists, wire the full HITL loop:
    //   • exec.approval.* RPC handlers — main flow + tests resolve approvals
    //     out-of-band through these handlers (already registered as the
    //     server's only owner of `exec_approval_manager`).
    //   • Approval requester — adapter feeds both the sandbox capability
    //     escalation path (`ApprovalGate.set_requester`) and the
    //     `ScopedToolService.with_confirmation` `requires_confirmation` seam
    //     (`set_confirmation_requester`, HITL P3).
    //   • Clarification manager — registered for HITL P4 `ask_user`, injected
    //     into `BuiltinToolRegistry` via the cell set up at agent boot, and
    //     shared with the `clarification.*` RPC handlers (the Panel's only way
    //     to answer — its traffic never traverses the inbound router).
    let clarification_manager = Arc::new(alephcore::clarification::ClarificationManager::new());
    // F-step: trusted A/B scope lifecycle. One `PublicApprovalLedger` is the
    // process-global capability-slot instance (A-step). The `OperatorControl`
    // wraps it and exposes the JSON-RPC surface an operator-tier connection
    // uses to grant or deny A-stage reads (registered in the block below).
    // The inbound router (E-step) takes the same `Arc` so the scope opened at
    // run entry matches the one the operator resolves against. Created here,
    // outside the handler-registration block, so it is still in scope when
    // `initialize_inbound_router` runs.
    let public_approval_ledger =
        Arc::new(alephcore::gateway::telecom::public_approval::PublicApprovalLedger::new());
    // Fail closed when the ledger cannot be installed: the capability slot
    // would then report a different ledger than the one the operator RPC and
    // the inbound router use. Without an OperatorControl, no operator handler
    // is registered and the router opens no A/B scope.
    let trusted_operator_control: Option<
        Arc<alephcore::gateway::telecom::operator_control::OperatorControl>,
    > = if alephcore::gateway::telecom::public_approval::install_global(
        public_approval_ledger.clone(),
    )
    .is_ok()
    {
        Some(Arc::new(
            alephcore::gateway::telecom::operator_control::OperatorControl::new(
                public_approval_ledger.clone(),
            ),
        ))
    } else {
        tracing::warn!(
            "telecom public-approval ledger already installed; operator approval surface disabled"
        );
        None
    };
    // `[telecom_private_read]`: the public private turn (owner memory,
    // read-only search, A/B operator approvals). Built only when explicitly
    // enabled AND the trusted operator plane is installed; the memory
    // backend is mandatory at this point of startup. Otherwise public runs
    // keep no tools and no private path.
    let public_private_turn: Option<alephcore::gateway::telecom::PrivateTurnWiring> = {
        let enabled = app_config_for_channels
            .read()
            .await
            .telecom_private_read
            .as_ref()
            .is_some_and(|section| section.enabled);
        match (enabled, trusted_operator_control.as_ref()) {
            (false, _) => None,
            (true, None) => {
                tracing::warn!(
                    "telecom_private_read enabled but the operator approval plane is unavailable; private turn disabled"
                );
                None
            }
            (true, Some(_)) => {
                // This startup path already requires a real memory backend;
                // initialization failure returns before reaching this block.
                // Wiring is NOT authority: the router additionally requires a
                // witness from its concrete registered SMS transport. The
                // factory still attaches no hosted relay or credentials.
                Some(alephcore::gateway::telecom::PrivateTurnWiring::new(
                    Arc::new(
                        alephcore::gateway::telecom::OwnerMemoryReadDriver::from_runtime(
                            memory_runtime.clone(),
                        ),
                    ),
                ))
            }
        }
    };
    {
        use alephcore::approval::adapters::ChannelApprovalBridgeAdapter;
        use alephcore::exec::approval::channel_bridge::ChannelApprovalBridge;

        // exec.approval.* RPC handlers — server handlers refcount is 1 here.
        // `session_store` backs the per-user visibility checks both methods
        // apply: the family is carved out of the admin gate so a member can
        // release their OWN parked tool call, and the scoping is what makes
        // that carve-out safe (see `handlers/exec_approvals.rs`).
        alephcore::gateway::handlers::exec_approvals::register_handlers(
            server.handlers_mut(),
            exec_approval_manager.clone(),
            session_store.clone(),
        );

        // exec.grants.* — the peacetime face of the same subsystem: what has
        // been allowed standing, and how to take it back. `grants::global()`
        // and NOT a fresh store: this must be the very instance the confirm
        // gate (`ScopedToolService::confirm_with_memory`) reads, or a
        // revocation would report success and change nothing.
        alephcore::gateway::handlers::exec_grants::register_handlers(
            server.handlers_mut(),
            alephcore::sandbox::exec_approval::grants::global(),
            session_store.clone(),
        );

        // clarification.* RPC handlers — same `Arc` the `ask_user` tool parks on.
        // `session_store` backs the P1 per-user visibility checks (spec
        // §11-1c) `register_handlers` now applies to both methods.
        alephcore::gateway::handlers::clarification::register_handlers(
            server.handlers_mut(),
            clarification_manager.clone(),
            session_store.clone(),
        );

        // F-step: register the operator JSON-RPC surface over the
        // `trusted_operator_control` created above this block, only when the
        // ledger was actually installed.
        if let Some(control) = trusted_operator_control.as_ref() {
            alephcore::gateway::telecom::operator_control::register_handlers(
                server.handlers_mut(),
                control.clone(),
            );
            if !args.daemon {
                println!("  Telecom public-approval ledger installed (A/B scope ready)");
            }
        }

        use alephcore::approval::adapters::FallbackApprovalRequester;
        use alephcore::approval::operator_requester::OperatorApprovalRequester;

        // W2 fix: the channel-bridge path now publishes `approval.*` frames
        // alongside `OperatorApprovalRequester`, so the Panel approval bell
        // mirrors a Telegram / Discord / Slack / iMessage card just like it
        // mirrors operator-tier cards. The bridge itself is unchanged for the
        // user (they still see Telegram buttons, plain-text menus) — the
        // event is purely a mirror, never a fallback.
        let bridge = Arc::new(ChannelApprovalBridge::with_event_bus(
            channel_registry.clone(),
            event_bus.clone(),
        ));
        let channel_adapter = Arc::new(ChannelApprovalBridgeAdapter::new(
            bridge,
            exec_approval_manager.clone(),
        ));
        // Operator/event-bus transport: the approval card an operator-tier
        // connection (the Panel) receives and resolves via `exec.approval.resolve`.
        let operator_requester = Arc::new(OperatorApprovalRequester::new(
            exec_approval_manager.clone(),
            event_bus.clone(),
        ));

        // Both human-approval paths — sandbox capability escalation (P1) and
        // confirm-gated tools (P3) — share one transport: prompt on the
        // originating channel, fall back to the operator when there is none.
        // Panel turns carry the `gui:chat` pseudo-channel, which is never
        // registered, so the channel transport alone would deny every Panel
        // approval without ever asking.
        let human_requester: Arc<dyn alephcore::sandbox::exec_approval::gate::ApprovalRequester> =
            Arc::new(FallbackApprovalRequester::new(
                channel_adapter,
                operator_requester.clone(),
            ));
        // Optional LLM risk triage in front of the human transports (codex
        // Guardian port, escalate-don't-deny): clearly-safe actions
        // auto-approve; everything else — judge errors and timeouts included
        // — reaches the human exactly as without the guardian. Off by
        // default (`[policies] guardian_review = true` + a default provider).
        let human_requester: Arc<dyn alephcore::sandbox::exec_approval::gate::ApprovalRequester> =
            match (
                app_config_snapshot.policies.guardian_review,
                agent_result.default_provider.clone(),
            ) {
                (true, Some(provider)) => {
                    if !args.daemon {
                        println!(
                            "  Guardian review enabled (LLM risk triage before approval prompts)"
                        );
                    }
                    Arc::new(
                        alephcore::approval::guardian_requester::GuardianApprovalRequester::new(
                            provider,
                            human_requester,
                        ),
                    )
                }
                (true, None) => {
                    tracing::warn!(
                        "[policies] guardian_review = true but no default provider is configured; \
                         approvals go straight to the human"
                    );
                    human_requester
                }
                _ => human_requester,
            };
        approval_gate.set_requester(human_requester.clone());
        alephcore::gateway::execution_engine::set_confirmation_requester(human_requester);

        // Phase 2b: operator-targeted approval for config-tier tools. A chat-tier
        // remote device calling a config tool suspends here until an operator
        // resolves it via `exec.approval.resolve`.
        //
        // A SECOND instance, not `operator_requester.clone()`: that one is the
        // fallback leg above, whose cards belong to the session that raised them
        // (a Panel `Ask`-tier tool). These belong to the operator — the gate
        // parked the call because the caller may not decide — so addressing them
        // to the caller's session would let a member answer their own
        // escalation. See `OperatorApprovalRequester`'s module doc.
        let operator_approval = Arc::new(OperatorApprovalRequester::for_config_tier(
            exec_approval_manager.clone(),
            event_bus.clone(),
        ));
        alephcore::gateway::execution_engine::set_config_approval_requester(
            operator_approval.clone(),
        );
        alephcore::gateway::desktop_capability::register_handlers(
            server.handlers_mut(),
            tool_registry_phase2.clone(),
            projection_host.facade(),
            Some(operator_approval),
        );

        // Phase 1 delivery surface: register the desktop shell as an addressable
        // outbound surface and spawn the core R5 router. The router applies the
        // "worth interrupting" policy (formerly in the shell) once and delivers to
        // every registered surface; the forward-filter routes by `audience`.
        {
            use alephcore::gateway::surface::delivery::SurfaceRegistry;
            use alephcore::gateway::surface::desktop::DesktopSurface;
            let surfaces: SurfaceRegistry =
                vec![std::sync::Arc::new(DesktopSurface::new(event_bus.clone()))];
            let router_bus = event_bus.clone();
            tokio::spawn(async move {
                alephcore::gateway::surface::r5_router::run(router_bus, surfaces).await;
            });
        }

        if !args.daemon {
            println!(
                "exec-approval: ApprovalGate + ScopedToolService.with_confirmation \
                 requester wired (Telegram channel approvals enabled)"
            );
        }
    }

    // Tool-result budget — install Layer 2 store + Layer 3 turn-budget
    // singletons. The store roots at `<config_dir>/data/tool_results/global/`
    // (`ALEPH_HOME`-aware) and is deliberately *shared*: the per-session scope
    // now rides on the handle, and the two seams that own session context
    // (`build_request_tool_service`, the orchestrator harness bridge) narrow it
    // with `ToolResultStore::for_session`.
    // Failure to create the store is not fatal — Layer 2 silently falls back to
    // in-line truncation.
    //
    // Both budget layers are sized from the model's usable window rather than
    // from fixed constants (B14). `token_budget` is the budget the orchestrator
    // built for its harness (`initialize_orchestrator` above) — read back from
    // it, not derived a second time, so there is one derivation and one
    // startup log line. A 32k local model thus no longer gets fixed budgets it
    // cannot possibly honor; large windows clamp back up to the constants.
    // `[context_budget] enabled = false`, or no orchestrator (no provider, so
    // no runs) → no window → constants.
    // The first value is a CEILING over every per-result budget (the default
    // and the larger read window), not the default budget itself.
    let window_tokens = server
        .orchestrator
        .as_ref()
        .and_then(|orch| {
            alephcore::orchestrator::HarnessRunner::context_budget_config(orch.harness.as_ref())
        })
        .map(|cb| cb.token_budget);
    let (per_result_tokens, max_turn_tokens) = window_tokens.map_or(
        (
            alephcore::tools::result_processing::MAX_RESULT_BUDGET_TOKENS,
            alephcore::tools::turn_budget::DEFAULT_MAX_TURN_TOKENS,
        ),
        alephcore::tools::turn_budget::budget_for_window,
    );
    match alephcore::tools::result_store::ToolResultStore::new("global") {
        Ok(store) => {
            let store = std::sync::Arc::new(store);
            alephcore::tools::result_store::set_global_tool_result_store(store);
            // Layer 2 ceiling. Applied inside `resolve_result_budget` rather than
            // threaded through `ToolService::execute`, whose callers sit in the
            // over-budget `harness/agent/act.rs` (R10). Ignored when it is not
            // actually a clamp-down — see `set_global_result_budget_ceiling`.
            alephcore::tools::result_processing::set_global_result_budget_ceiling(
                per_result_tokens,
            );
            let budget = std::sync::Arc::new(alephcore::tools::turn_budget::TurnResultBudget::new(
                max_turn_tokens,
            ));
            alephcore::tools::turn_budget::set_global_turn_result_budget(budget);
            // TTL hygiene for crash-orphan spill dirs is owned by
            // `set_global_tool_result_store` (auto-spawns the periodic
            // sweeper since main's c1756ce80).
            if !args.daemon {
                // The ceiling in effect, not the one derived: the setter declines
                // one that would clamp nothing.
                let ceiling =
                    alephcore::tools::result_processing::installed_result_budget_ceiling()
                        .map_or_else(|| "none".to_string(), |c| c.to_string());
                println!(
                    "tool-result-budget: ToolResultStore + TurnResultBudget wired \
                     (<config_dir>/data/tool_results/global/, session-scoped handles, \
                     result_ceiling={ceiling}, max_turn_tokens={max_turn_tokens})"
                );
            }
        }
        Err(e) => {
            // One fault, three slots. Each gets its own stamp because each has
            // its own reader, and one of them (`tools/turn-budget`) FAILS OPEN:
            // absent, every caller keeps behaving as though a turn cap were
            // being enforced.
            const WHY: &str = "the tool-result store could not be created under \
                 `<config_dir>/data/tool_results/global/`, so Layer 2 (per-result \
                 spill) and Layer 3 (per-turn budget) are both disabled — the \
                 accompanying \"tool-result-budget store init failed\" warning \
                 names the I/O error. Check the data directory is writable.";
            alephcore::tools::result_store::decline_global_tool_result_store(WHY);
            alephcore::tools::result_processing::decline_global_result_budget_ceiling(WHY);
            alephcore::tools::turn_budget::decline_global_turn_result_budget(WHY);
            tracing::warn!(
                error = %e,
                "tool-result-budget store init failed; Layer 2 + Layer 3 disabled"
            );
        }
    }

    // Inject ChannelRegistry into BuiltinToolRegistry (deferred — channels created after tools)
    if let Some(ref cell) = agent_result.channel_registry_cell {
        if cell.set(channel_registry.clone()).is_err() {
            tracing::warn!(
                "Failed to inject ChannelRegistry into BuiltinToolRegistry: cell already initialized"
            );
        } else {
            tracing::info!(
                "ChannelRegistry injected into BuiltinToolRegistry for channel_pairing tool"
            );
        }
    }

    // Inject ClarificationManager into BuiltinToolRegistry (deferred) — enables `ask_user` (HITL P4).
    if let Some(ref cell) = agent_result.clarification_manager_cell {
        if cell.set(clarification_manager.clone()).is_err() {
            tracing::warn!(
                "Failed to inject ClarificationManager into BuiltinToolRegistry: cell already initialized"
            );
        } else {
            tracing::info!(
                "ClarificationManager injected into BuiltinToolRegistry for ask_user tool"
            );
        }
    }

    // Approval-button callback sink — intercepts `cb_` callback messages in
    // the inbound router and routes them through `exec_approval_manager`.
    let approval_callback_sink: Option<
        Arc<dyn alephcore::gateway::inbound_router::approval_callback::ApprovalCallbackSink>,
    > = Some(Arc::new(
        alephcore::approval::callback_sink::ManagerCallbackSink::new(exec_approval_manager.clone()),
    ));

    // Channel health monitor — safety net that auto-restarts wedged channels
    // (status=Error + silent past the staleness threshold). Each channel still
    // owns its own reconnect backoff for detected drops; this catches the
    // undetected "zombie socket" case. `check_secs = 0` disables it.
    startup_resources.install_channel_health(
        alephcore::gateway::channel_health_monitor::ChannelHealthMonitor::start(
            channel_registry.clone(),
            full_config.gateway.channel_health.clone(),
        ),
    );

    let inbound_worker = initialize_inbound_router(
        channel_registry.clone(),
        channel_policy,
        agent_result.execution_adapter,
        agent_result.agent_registry,
        channel_pairing_store,
        auth_bundle.security_store.clone(),
        shared_orch,
        gc_executor,
        workspace_manager,
        agent_result.default_provider,
        agent_result.tool_catalog,
        Some(session_store.clone()),
        Some(app_config_for_channels.clone()),
        agent_result.generation_registry,
        auth_bundle.auth_ctx.shared_token_mgr.clone(),
        approval_callback_sink,
        exec_approval_manager,
        clarification_manager.clone(),
        agent_result.coord_task_store.clone(),
        agent_result.dispatch_signal.clone(),
        trusted_operator_control.clone(),
        public_private_turn,
        args.daemon,
        startup_resources.channel_shutdown(),
    )
    .await;
    startup_resources.install_inbound_worker(inbound_worker);

    let start_results = channel_registry.start_all().await;
    for (id, result) in &start_results {
        match result {
            Ok(()) => println!("  ✓ Channel {id} started"),
            Err(error) => eprintln!("  ✗ Channel {id} failed: {error}"),
        }
    }
    if !args.daemon {
        let started = start_results
            .iter()
            .filter(|(_, result)| result.is_ok())
            .count();
        println!("Auto-started {}/{} channels", started, start_results.len());
    }
    if let Some(store) = channel_delivery_store {
        startup_resources.install_delivery_worker(store);
    }

    // Same file `Config::load` / `ConfigPatcher` / `AgentManager` use — the
    // watcher must not reload from a different one than the rest of the
    // process reads (`config.path` RPC reports the watcher's answer).
    let config_path = Some(alephcore::Config::effective_path());
    let config_watcher_handle = setup_config_watcher(
        &mut server,
        config_path,
        &event_bus,
        args.daemon,
        Some(app_config_for_reload),
        channel_registry.clone(),
    )
    .await
    .map(|(_, handle)| handle);

    let webchat_handle = start_webchat_server(args, &final_bind, final_port).await?;

    let ipc_data_dir = match alephcore::utils::paths::get_data_dir() {
        Ok(d) => Some(d),
        Err(e) => {
            tracing::warn!(error = %e, "skipping IPC endpoint discovery write — data_dir not resolvable");
            None
        }
    };
    #[cfg(unix)]
    let private_ipc = private_ipc_dir.as_ref().map(|dir| DesktopIpcEndpoint {
        instance_id: server.instance_id.clone(),
        path: dir.path().join("gw.sock"),
    });
    #[cfg(not(unix))]
    let private_ipc: Option<DesktopIpcEndpoint> = None;
    let desktop_ipc = args
        .desktop_ipc
        .as_deref()
        .or_else(|| private_ipc.as_ref().map(|endpoint| endpoint.path.as_path()));

    // Long-running RSS observability — single grep-friendly `[MEMORY]` line
    // every `gateway.memory_monitor_secs` seconds. `0` disables. The common
    // shutdown path emits the final "[MEMORY] reason=shutdown" line.
    let mut memory_monitor = alephcore::gateway::memory_monitor::MemoryMonitor::start(
        full_config.gateway.memory_monitor_secs,
    );

    // Install the runtime-metadata footer configuration so reply-emitter
    // construction paths can opt-in without threading FullGatewayConfig.
    // Idempotent; second/later starts in tests are a no-op.
    alephcore::gateway::runtime_footer::set_global_config(
        full_config.gateway.runtime_footer.clone(),
    );

    let (shutdown, control, ready) = GatewayRunControl::channel();
    let (run_result, started_gateway) = tokio::join!(
        startup_resources.run_gateway(
            &server,
            desktop_ipc,
            (shutdown, control),
            args,
            daemon_shutdown
        ),
        StartedGateway::observe_readiness(
            ready,
            ipc_data_dir.as_deref(),
            private_ipc.clone(),
            &full_config,
            |addr, endpoint_url| {
                if !args.daemon {
                    announce_gateway_startup(addr, endpoint_url, &full_config);
                }
            },
            async |event, env| fire_global_observer(event, "gateway", env).await,
        ),
    );
    if let Some(handle) = webchat_handle {
        handle.abort();
        if let Err(e) = handle.await {
            if !e.is_cancelled() {
                tracing::warn!("WebChat server task ended with error: {}", e);
            }
        }
    }
    let quiesce_producers = async {
        // Cancel config watcher background task if it was spawned
        if let Some(handle) = config_watcher_handle {
            handle.abort();
            if let Err(e) = handle.await {
                if !e.is_cancelled() {
                    tracing::warn!("Config watcher task ended with error: {}", e);
                }
            }
        }
        let extension_manager = alephcore::extension::try_extension_manager();
        if let Some(em) = &extension_manager {
            if let Err(error) = em.stop_watcher() {
                tracing::warn!(%error, "Extension watcher orderly shutdown failed");
            }
        }

        // Signal both timers before awaiting their loops. Plugin services and
        // timer ticks may still need the MCP manager until that point.
        if let Some(ref hb_svc) = heartbeat_service {
            let svc = hb_svc.lock().await;
            svc.request_shutdown();
        }

        if let Some(ref cron_svc) = cron_service {
            let svc = cron_svc.lock().await;
            svc.request_shutdown();
        }

        // Join the loops before publishing GatewayStop. Already spawned job
        // futures have their own budgets and are outside these join handles.
        if let Some(handle) = cron_timer_handle {
            match handle.await {
                Ok(()) => tracing::info!("cron timer loop: drained cleanly"),
                Err(error) => {
                    tracing::warn!(%error, "cron timer loop: join error after shutdown");
                }
            }
        }
        if let Some(handle) = heartbeat_timer_handle {
            match handle.await {
                Ok(()) => tracing::info!("heartbeat timer loop: drained cleanly"),
                Err(error) => {
                    tracing::warn!(%error, "heartbeat timer loop: join error after shutdown");
                }
            }
        }

        if let Some(em) = extension_manager {
            let stopped = em.stop_all_services().await;
            if stopped > 0 {
                tracing::info!(count = stopped, "plugin services stopped at shutdown");
            }
        }
        if let Some(ref h) = mcp_handle {
            if let Err(error) = h.shutdown().await {
                tracing::warn!(%error, "MCP manager orderly shutdown failed");
            }
        }
        // The shutdown reply precedes the actor's final event and exit.
        if let Some(task) = mcp_task {
            if let Err(error) = task.await {
                tracing::warn!(%error, "MCP manager join failed after shutdown");
            }
        }
        if let Some(broadcaster) = auth_bundle.mdns_broadcaster {
            broadcaster.shutdown();
        }
    };
    let gateway_stop = async {
        #[cfg(unix)]
        drop(private_ipc_dir);
        if let Some(started_gateway) = started_gateway {
            started_gateway
                .observe_stop(async |event, env| fire_global_observer(event, "gateway", env).await)
                .await;
        }
    };
    let startup_cleanup = startup_resources
        .cleanup_with_gateway_stop(quiesce_producers, gateway_stop)
        .await;
    if let Err(error) = &startup_cleanup {
        tracing::warn!(%error, "Startup resource cleanup failed; continuing sibling teardown");
    }
    // Dispose the builtin router scope first so it runs before the bash reaper
    // and any other registry-touching teardown. Taking rather than borrowing
    // moves ownership out of the `Option` so a second dispose is impossible.
    if let Some(scope) = builtin_registration_scope.take() {
        // `dispose` returns a `ToolDisposeReport`, not a `Result`: every step
        // runs even when some fail, so the failure signal is the report's
        // `all_ok()`, not an `Err`. Matches `registration.rs` / `tool_bridge.rs`.
        let report = scope.dispose().await;
        if !report.all_ok() {
            tracing::warn!(
                owner = %report.owner,
                failures = ?report.failures().collect::<Vec<_>>(),
                "failed to dispose builtin tool router scope"
            );
        }
    }
    // Tear down the markdown-skill owner right after the builtin scope, still
    // before the bash reaper and any later registry-touching teardown. The
    // owner static is configured at boot (set_markdown_skill_registry), so the
    // scope it holds must be disposed here rather than dropped earlier.
    // `take_shutdown` runs inside the owner lock (std Mutex) so the take is
    // atomic with respect to any in-flight install/remove; the guard is
    // dropped at the semicolon, so no lock is held across the `dispose().await`
    // below.
    let markdown_scope = alephcore::tools::markdown_skill::markdown_skill_registry_owner()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take_shutdown();
    let markdown_report = markdown_scope.dispose().await;
    if !markdown_report.all_ok() {
        tracing::warn!(
            owner = %markdown_report.owner,
            failures = ?markdown_report.failures().collect::<Vec<_>>(),
            "failed to dispose markdown skill registry scope"
        );
    }
    // Both signal exits and listener errors reach this funnel.
    // Seal new shell jobs before awaiting their native cleanup, not merely
    // the drop of their task, and report any remaining unconfirmed jobs.
    let unconfirmed = alephcore::builtin_tools::bash_exec::shutdown_background_jobs().await;
    if unconfirmed > 0 {
        tracing::warn!(unconfirmed, "shell cleanup was not confirmed on shutdown");
    }
    // Browser companions own their own close/revoke/reap protocol.
    // Unconfirmed exits here are distinct from the Memory completion barrier.
    match tokio::time::timeout(
        std::time::Duration::from_secs(15),
        alephcore::builtin_tools::browser_tools::companion::shutdown_all_companions(),
    )
    .await
    {
        Ok(0) => {}
        Ok(unconfirmed) => tracing::warn!(
            unconfirmed,
            "managed companion exit was not confirmed on shutdown"
        ),
        Err(_) => tracing::warn!("managed companion shutdown timed out"),
    }
    // PTY kill/journal/driver join is owned by StartupResources above, before
    // final capability events, event-hub close, bridge join and scope disposal.
    // Same shape and the same reason as the background-bash reap above: the
    // browsers are OUR child processes, `Child` does not kill on drop, and
    // under `attach --cdp` playwright-cli was never their parent. Reached by
    // both signal paths and by a fatal listener error. Without it
    // every restart leaves a Chromium behind for the next boot's sweep to
    // find — and on a host where argv is unreadable that sweep declines to
    // act, by design, so the leak would be permanent.
    // Browser reaping retains its own bounded child-exit policy; it does not
    // impose a deadline on the source-owned Memory drain above.
    let browsers =
        alephcore::browser::manager::shutdown_browsers_global(ORDERLY_BROWSER_STOP_BUDGET).await;
    if browsers > 0 {
        tracing::info!(count = browsers, "stopped managed browsers on shutdown");
    }
    // The projection barrier. Everything that could append an event has stopped
    // by now, but the drain is asynchronous: without this the process can exit
    // (and drop the store) with rows still queued — a projection gap
    // manufactured by the ORDERLY path, which the next boot's activity-window
    // repair then has to clean up. Placed after the background reap for the
    // same reason that reap is here: a background job's last tool result is an
    // event too. Timeout rather than an unbounded wait, so a wedged drain
    // cannot hold the shutdown open; a timeout is reported, never swallowed.
    match message_projector
        .flush(std::time::Duration::from_secs(5))
        .await
    {
        Ok(()) => tracing::debug!("message projector drained before shutdown"),
        Err(e) => tracing::warn!(
            error = %e,
            "message projector did not drain before shutdown; the next boot's \
             activity-window repair will fill whatever was still queued"
        ),
    }
    memory_monitor.shutdown().await;

    // Drain the signed operation ledger LAST — after everything that can still
    // dispatch a tool has been told to stop. Appends are enqueued on a bounded
    // channel and written by one task; exiting with records still in it loses
    // them *and* the count of them, because nothing failed — the write simply
    // never ran, and that is the one hole neither a chain check nor the loss
    // counter can reveal. Bounded, because a wedged writer must not be able to
    // hold the process open: a timeout here is reported, not waited out.
    match tokio::time::timeout(
        std::time::Duration::from_secs(5),
        alephcore::identity::flush(),
    )
    .await
    {
        Ok(true) => tracing::debug!("agent ledger drained at shutdown"),
        Ok(false) => {} // no ledger installed in this build/run
        Err(_) => tracing::error!(
            "agent ledger did not drain within 5s — records enqueued before shutdown may \
             be missing from the chains, and no verification can see them"
        ),
    }

    run_result?;
    startup_cleanup?;

    Ok(())
}

#[cfg(all(test, windows))]
mod panel_overflow_fixture;

#[cfg(test)]
mod tests {
    use super::{
        diagnostics_enabled_from_env, startup_diagnostics_control, OwnershipTree, ProjectionHost,
    };
    use alephcore::cli::endpoint::{read_endpoint, remove_endpoint};
    use std::sync::Arc;

    #[tokio::test]
    async fn desktop_shutdown_ingress_wins_between_shutdown_poll_and_readiness() {
        use super::*;
        use crate::cli::Args;
        use clap::Parser;
        use helpers::{wait_for_graceful_shutdown, ShutdownRequest};
        use std::time::Duration;
        use tokio::sync::{oneshot, Notify};

        let dir = tempfile::tempdir().unwrap();
        let mut args = Args::parse_from(["aleph-server", "--desktop-shutdown-stdin"]);
        args.pid_file = dir
            .path()
            .join("gateway.pid")
            .to_string_lossy()
            .into_owned();
        std::fs::write(&args.pid_file, std::process::id().to_string()).unwrap();
        let config = FullGatewayConfig::default();
        let gateway = GatewayServer::new("127.0.0.1:0".parse().unwrap());
        let (stop, control, ready) = GatewayRunControl::channel();
        let request = Arc::new(ShutdownRequest::new(stop, None));
        let (notify, received) = oneshot::channel();
        let shutdown =
            wait_for_graceful_shutdown(&args, Arc::new(Notify::new()), &request, Some(received));
        tokio::pin!(shutdown);
        assert!(futures_util::poll!(&mut shutdown).is_pending());

        // Deliver the byte after the shutdown branch was polled. Do not poll it
        // again before serving attempts readiness, as in the select's next arm.
        ShutdownRequest::read_desktop_request(
            &[aleph_protocol::panel_shell::DESKTOP_SHUTDOWN_BYTE][..],
            &Arc::downgrade(&request),
            notify,
        );
        let (served, started) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                gateway.run_with_desktop_ipc_ready(control, None),
                StartedGateway::observe_readiness(
                    ready,
                    Some(dir.path()),
                    None,
                    &config,
                    |_, _| panic!("cancelled startup printed a banner"),
                    async |event, _| panic!("cancelled startup emitted {event:?}"),
                ),
            )
        })
        .await
        .expect("desktop ingress must stop serving without polling the shutdown notification");
        served.unwrap();
        assert!(started.is_none());
        assert_eq!(read_endpoint(dir.path()).unwrap(), None);
        assert!(std::path::Path::new(&args.pid_file).exists());
        assert!(request.finish_serving());
        shutdown.await;
        assert!(!std::path::Path::new(&args.pid_file).exists());
    }

    #[tokio::test]
    async fn gateway_start_publication_rejects_withdrawn_receipt() {
        use super::*;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let config = FullGatewayConfig::default();
        for cancel in [true, false] {
            let gateway = GatewayServer::new("127.0.0.1:0".parse().unwrap());
            let (stop, control, ready) = GatewayRunControl::channel();
            let mut serving = Box::pin(gateway.run_with_desktop_ipc_ready(control, None));
            tokio::time::timeout(Duration::from_secs(5), async {
                while ready.is_empty() {
                    assert!(futures_util::poll!(&mut serving).is_pending());
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the listener must deliver its address before startup consumes it");

            let serving = if cancel {
                // Desktop stdin must invalidate a delivered receipt synchronously,
                // before the serving future can poll shutdown and clear readiness.
                let request = Arc::new(helpers::ShutdownRequest::new(stop, None));
                let (notify, received) = tokio::sync::oneshot::channel();
                helpers::ShutdownRequest::read_desktop_request(
                    &[aleph_protocol::panel_shell::DESKTOP_SHUTDOWN_BYTE][..],
                    &Arc::downgrade(&request),
                    notify,
                );
                received.await.unwrap();
                Some(serving)
            } else {
                // Listener teardown also withdraws readiness while ingress is live.
                drop(serving);
                None
            };
            let mut announced = false;
            let mut dispatched = false;
            let started = StartedGateway::observe_readiness(
                ready,
                Some(dir.path()),
                None,
                &config,
                |_, _| announced = true,
                async |_, _| dispatched = true,
            )
            .await;
            assert_eq!(read_endpoint(dir.path()).unwrap(), None);
            assert!(!announced, "withdrawn startup printed a banner");
            assert!(!dispatched, "withdrawn startup dispatched GatewayStart");
            assert!(started.is_none());
            if let Some(serving) = serving {
                tokio::time::timeout(Duration::from_secs(5), serving)
                    .await
                    .unwrap()
                    .unwrap();
            }
        }
    }

    #[tokio::test]
    async fn gateway_start_publication_follows_serving() {
        use super::*;
        use crate::cli::Args;
        use alephcore::gateway::server::GatewayError;
        use clap::Parser;
        use std::time::Duration;
        use tokio::sync::Notify;

        let dir = tempfile::tempdir().unwrap();
        let mut args = Args::parse_from(["aleph-server", "--daemon"]);
        args.pid_file = dir
            .path()
            .join("gateway.pid")
            .to_string_lossy()
            .into_owned();
        let config = FullGatewayConfig::default();
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        for replace_publication in [false, true] {
            let gateway = GatewayServer::new("127.0.0.1:0".parse().unwrap());
            let (stop, control, ready) = GatewayRunControl::channel();
            let daemon_shutdown = Arc::new(Notify::new());
            let mut resources = builder::StartupResources::new();
            let start = StartedGateway::observe_readiness(
                ready,
                Some(dir.path()),
                None,
                &config,
                |_, _| {},
                async |event, env| {
                    assert_eq!(event, HookEvent::GatewayStart);
                    let port = env
                        .iter()
                        .find(|(key, _)| *key == "GATEWAY_PORT")
                        .unwrap()
                        .1
                        .parse::<u16>()
                        .unwrap();
                    assert_ne!(port, 0);
                    let expected_live_url = format!("http://127.0.0.1:{port}");
                    let published = read_endpoint(dir.path()).unwrap().unwrap();
                    assert_eq!(published.url, expected_live_url);
                    assert_eq!(published.pid, std::process::id());
                    assert!(published.writer_is_live());
                    let response = client
                        .get(format!("{expected_live_url}/ready"))
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(response.status(), reqwest::StatusCode::OK);
                    daemon_shutdown.notify_one();
                },
            );
            tokio::pin!(start);
            assert!(futures_util::poll!(&mut start).is_pending());
            assert_eq!(read_endpoint(dir.path()).unwrap(), None);
            let (result, started) = tokio::time::timeout(Duration::from_secs(10), async {
                tokio::join!(
                    resources.run_gateway(
                        &gateway,
                        None,
                        (stop, control),
                        &args,
                        daemon_shutdown.clone()
                    ),
                    start,
                )
            })
            .await
            .expect("start observer must be able to call the serving Gateway and request stop");
            result.unwrap();
            resources.cleanup().await.unwrap();
            let previous = read_endpoint(dir.path()).unwrap().unwrap();
            let stopped_addr = previous.url.strip_prefix("http://").unwrap();
            let rebound = std::net::TcpListener::bind(stopped_addr).unwrap();
            let replacement = replace_publication.then(|| {
                let mut replacement = previous.clone();
                replacement.started_at.push_str("-replacement");
                write_endpoint(dir.path(), &replacement).unwrap();
                replacement
            });
            let mut stops = 0;
            started
                .unwrap()
                .observe_stop(async |event, _| {
                    assert_eq!(event, HookEvent::GatewayStop);
                    assert_eq!(read_endpoint(dir.path()).unwrap(), replacement);
                    stops += 1;
                })
                .await;
            assert_eq!(stops, 1);
            remove_endpoint(dir.path()).unwrap();
            drop(rebound);
        }

        let incumbent = IpcEndpoint::current("http://127.0.0.1:12345");
        write_endpoint(dir.path(), &incumbent).unwrap();
        let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        for cancel_before_bind in [false, true] {
            let gateway = GatewayServer::new(occupied.local_addr().unwrap());
            let (stop, control, ready) = GatewayRunControl::channel();
            let daemon_shutdown = Arc::new(Notify::new());
            if cancel_before_bind {
                daemon_shutdown.notify_one();
            }
            let mut resources = builder::StartupResources::new();
            let (result, started) = tokio::join!(
                resources.run_gateway(&gateway, None, (stop, control), &args, daemon_shutdown),
                StartedGateway::observe_readiness(
                    ready,
                    Some(dir.path()),
                    None,
                    &config,
                    |_, _| panic!("unready startup printed a banner"),
                    async |event, _| panic!("unexpected observer {event:?} before readiness"),
                ),
            );
            if cancel_before_bind {
                result.unwrap();
            } else {
                assert!(matches!(result, Err(GatewayError::BindFailed { .. })));
            }
            resources.cleanup().await.unwrap();
            assert!(started.is_none());
            assert_eq!(
                read_endpoint(dir.path()).unwrap().as_ref(),
                Some(&incumbent)
            );
        }
    }

    #[tokio::test]
    async fn gateway_start_publication_failure_preserves_another_endpoint() {
        use super::*;

        let root = tempfile::tempdir().unwrap();
        let missing_data_dir = root.path().join("missing");
        let incumbent = IpcEndpoint::current("http://127.0.0.1:12345");
        let gateway = GatewayServer::new("127.0.0.1:0".parse().unwrap());
        let (stop, control, ready) = GatewayRunControl::channel();
        let config = FullGatewayConfig::default();
        let (result, started) =
            tokio::join!(gateway.run_with_desktop_ipc_ready(control, None), async {
                let started = StartedGateway::observe_readiness(
                    ready,
                    Some(&missing_data_dir),
                    None,
                    &config,
                    |_, _| {},
                    async |event, _| {
                        assert_eq!(event, HookEvent::GatewayStart);
                        assert!(!missing_data_dir.exists());
                        std::fs::create_dir(&missing_data_dir).unwrap();
                        write_endpoint(&missing_data_dir, &incumbent).unwrap();
                    },
                )
                .await;
                stop.cancel();
                started
            });
        result.unwrap();
        started
            .unwrap()
            .observe_stop(async |event, _| {
                assert_eq!(event, HookEvent::GatewayStop);
                assert_eq!(
                    read_endpoint(&missing_data_dir).unwrap(),
                    Some(incumbent.clone())
                );
            })
            .await;
    }

    /// `spend::install_policy`/`spend::install_ledger` had **zero production
    /// callers** until this round wired them in here — every mention of
    /// either name anywhere in `src/` was inside `#[cfg(test)]` or a doc
    /// comment. On a real server that meant `spend::check` never denied
    /// anything (the process-wide policy fell back to
    /// `SpendPolicy::default()`, whose `enabled()` is `false`) and every
    /// spend row lived in a process-lifetime `InMemorySpendLedger` that
    /// never survived a restart — nine tasks of ceiling enforcement, inert,
    /// with no compile error, no test going red, and a running server that
    /// looked exactly like a correctly-configured one with no ceiling set.
    /// Nothing else can see this failure, so this is a source-level census:
    /// assert a production (comment-stripped) call to each name exists.
    ///
    /// `install_users_store` joined the list in round 11 for the same reason:
    /// its only consumer (`scope::authority::resolve`) degrades to `Legacy`
    /// silently when it is missing. `install_degraded_users_store` joined it
    /// in the round-11 final round (re-review N3): without it the in-memory
    /// fallback store would be installed as a durable one, and every member
    /// it has no row for would resolve `Gone` — not `Unknown` — and have its
    /// background work disabled for good. Its presence alone is not enough:
    /// the fallback (`Some(reason)`) arm must be the one that calls it, so
    /// the arm pairing is pinned too.
    ///
    /// CRLF-safe (`\r` stripped before any split — an anchored
    /// `"\n#[cfg(test)]"` needle matches nothing on this repo's Windows
    /// checkout, silently turning "production" into the whole file) and
    /// comment-stripped (a doc comment naming either function — this one
    /// included — would satisfy a naive `contains` otherwise; see CLAUDE.md
    /// §10 for the documented failure that shape causes).
    #[test]
    fn boot_installs_the_spend_policy_and_the_spend_ledger() {
        let src = include_str!("mod.rs").replace('\r', "");
        let production = alephcore::utils::source_scan::production_prefix(&src);
        assert!(
            production.len() < src.len(),
            "the #[cfg(test)] split matched nothing — this test would be \
             reading its own source, and would trivially pass by finding \
             its own doc comment"
        );
        let production = alephcore::utils::source_scan::code_text(&production);
        for call in [
            "install_policy(",
            "install_ledger(",
            "install_users_store(",
            "install_degraded_users_store(",
        ] {
            assert!(
                production.contains(call),
                "start/mod.rs must contain a production call to {call} — \
                 without it the handle is wired to nothing boot installs: \
                 for the spend pair the server runs as if no ceiling were \
                 ever configured; for the users store every fire-time \
                 authority check answers Legacy and a deactivated or \
                 demoted principal's background work runs unchecked"
            );
        }
        // Which arm calls which: whitespace-free, so formatting cannot move it.
        let compact: String = production.chars().filter(|c| !c.is_whitespace()).collect();
        let store = "alephcore::gateway::security::store::";
        assert!(
            compact.contains(&format!("None=>{store}install_users_store(")),
            "the durable-store (`None`) arm of `security_store_fallback` must install the \
             users store as durable"
        );
        let degraded = format!("{store}install_degraded_users_store(");
        let arm_head = compact
            .find(&degraded)
            .and_then(|at| compact.get(..at))
            .and_then(|head| head.rsplit_once("Some("))
            .map(|(_, binding)| binding);
        assert!(
            arm_head.is_some_and(
                |b| b.strip_suffix(")=>").is_some_and(|name| !name.is_empty()
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
            ),
            "the fallback (`Some(reason)`) arm of `security_store_fallback` must call \
             install_degraded_users_store — installed as durable, the fallback store answers \
             `Gone` for every member it has no row for (final review I3); got arm head \
             {arm_head:?}"
        );
    }

    /// Same shape as the spend census above: the face has a process-global
    /// handle, and a handle boot never installs is a route that never mounts
    /// and a `list_changed` nobody sends — with nothing red. Both arms must
    /// exist in production text: an install, and a decline with a reason.
    #[test]
    fn boot_installs_or_declines_the_mcp_face() {
        let src = include_str!("mod.rs").replace('\r', "");
        let production = alephcore::utils::source_scan::production_prefix(&src);
        assert!(production.len() < src.len());
        let production = alephcore::utils::source_scan::code_text(&production);
        for call in ["install_mcp_face(", "decline_mcp_face(", "set_mcp_face("] {
            assert!(
                production.contains(call),
                "start/mod.rs must contain a production call to {call}"
            );
        }
    }

    /// `users.*` has TWO registration faces — this file at boot, and
    /// `gateway::handlers::mod`'s default in-memory registry, whose own
    /// comment says boot re-registers against the same store. A method added
    /// to one and not the other resolves in half the processes that run this
    /// code and in half the test harnesses, with nothing red.
    ///
    /// This is the boot half, and its expectation is **derived from the other
    /// face's source**, never from a list retyped here: every `users.` method
    /// the default registry registers must also be registered here. The
    /// mirror-image direction is asserted on the library side
    /// (`gateway::handlers::users`'s
    /// `the_default_registry_and_boot_register_the_same_users_methods`), so
    /// neither face can grow a method the other lacks.
    ///
    /// The registration here lives inside an `async fn` that opens sockets
    /// and databases, so the only thing a unit test can read is the source.
    ///
    /// CRLF-safe and comment-stripped for the reason the spend census above
    /// documents: an anchored `"\n#[cfg(test)]"` needle matches nothing on a
    /// Windows checkout, and a doc comment naming the method — this one
    /// included — would satisfy a naive `contains`.
    #[test]
    fn boot_registers_every_users_method_the_default_registry_has() {
        let boot = include_str!("mod.rs").replace('\r', "");
        let boot_production = alephcore::utils::source_scan::production_prefix(&boot);
        assert!(
            boot_production.len() < boot.len(),
            "the #[cfg(test)] split matched nothing — this test would be \
             reading its own source"
        );
        let boot_production =
            alephcore::utils::source_scan::code_keeping_literals(&boot_production);

        let defaults = include_str!("../../../../gateway/handlers/mod.rs").replace('\r', "");
        let defaults = alephcore::utils::source_scan::code_keeping_literals(
            &alephcore::utils::source_scan::production_prefix(&defaults),
        );
        let wanted = registered_users_methods(&defaults);
        assert!(
            wanted.contains(&"users.get".to_string()),
            "the scrape found no `users.get` in the default registry — this \
             guard is reading the wrong file or the wrong shape, and would \
             pass over an empty set"
        );

        for method in wanted {
            assert!(
                boot_production.contains(&format!("register(\"{method}\"")),
                "{method} is registered in the default registry but boot never \
                 registers it — it would resolve in test harnesses and be \
                 METHOD_NOT_FOUND on a real server"
            );
        }
    }

    /// N2's fifth freeze leg reads the team stores through a boot-installed
    /// slot; a boot that never installs it makes every deactivation report
    /// the leg "not measured", forever, with nothing red.
    #[test]
    fn boot_installs_or_declines_the_team_background_stores() {
        let src = include_str!("mod.rs").replace('\r', "");
        let production = alephcore::utils::source_scan::production_prefix(&src);
        assert!(
            production.len() < src.len(),
            "the #[cfg(test)] split matched nothing"
        );
        let production = alephcore::utils::source_scan::code_text(&production);
        for call in ["install_background_stores(", "decline_background_stores("] {
            assert!(
                production.contains(call),
                "start/mod.rs must call teams::{call}"
            );
        }
    }

    /// Every `users.*` method name a `.register("…")` call in `src` names.
    fn registered_users_methods(src: &str) -> Vec<String> {
        src.split("register(\"users.")
            .skip(1)
            .filter_map(|seg| seg.split('"').next())
            .map(|suffix| format!("users.{suffix}"))
            .collect()
    }
    #[tokio::test]
    async fn diagnostics_requires_exact_startup_env() {
        let registry = alephcore::tools::ToolHandlerRegistry::new();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(registry, Arc::clone(&tree));
        let other_tree = Arc::new(OwnershipTree::new());

        for value in [
            None,
            Some(""),
            Some("0"),
            Some("true"),
            Some("TRUE"),
            Some(" 1"),
            Some("1 "),
            Some("01"),
            Some("1\n"),
        ] {
            // Drive the REAL production predicate (not a test-local copy of
            // it): every non-exact value must be decided "disabled".
            let enabled = diagnostics_enabled_from_env(value);
            assert!(!enabled, "{value:?} must not enable diagnostics");
            let control =
                startup_diagnostics_control(Arc::clone(&host), Arc::clone(&other_tree), enabled)
                    .expect("disabled values must not construct a mismatched control");
            assert!(
                control.is_none(),
                "diagnostics must be disabled for env value {value:?}"
            );
        }

        assert!(diagnostics_enabled_from_env(Some("1")));
        let control = startup_diagnostics_control(
            Arc::clone(&host),
            Arc::clone(&tree),
            diagnostics_enabled_from_env(Some("1")),
        )
        .expect("the canonical host/tree pair must construct successfully")
        .expect("exactly `1` must enable diagnostics");
        assert_eq!(
            control.status().unwrap().lifecycle,
            alephcore::capability::diagnostic_control::DiagnosticLifecycle::Active
        );

        let mismatch = match startup_diagnostics_control(Arc::clone(&host), other_tree, true) {
            Ok(_) => panic!("a second owner authority must be rejected"),
            Err(error) => error,
        };
        assert_eq!(
            mismatch,
            alephcore::capability::diagnostic_control::DiagnosticError::AuthorityMismatch
        );
    }

    #[test]
    fn disabled_startup_does_not_construct_diagnostic_control() {
        let src = include_str!("mod.rs").replace('\r', "");
        let production = alephcore::utils::source_scan::code_text(
            &alephcore::utils::source_scan::production_prefix(&src),
        );
        let mount = production
            .find("ProjectionHost::mount_with_runtime_and_events(")
            .expect("startup must mount the canonical host with one diagnostics decision");
        let decision = production
            .find("let diagnostics_enabled =")
            .expect("startup must make one exact diagnostics enablement decision");
        assert_eq!(production.matches("let diagnostics_enabled =").count(), 1);
        assert!(decision < mount);
        let mount_call = production[mount..]
            .split_once(");")
            .expect("the canonical mount call must terminate")
            .0;
        assert!(
            mount_call.trim_end().ends_with("diagnostics_enabled,"),
            "the canonical mount must receive the single diagnostics decision"
        );
        let registration = production
            .find("register_agent_handlers(")
            .expect("startup must pass the decision into agent registration");
        assert!(decision < registration);
        let production_with_literals = alephcore::utils::source_scan::code_keeping_literals(
            &alephcore::utils::source_scan::production_prefix(&src),
        );
        assert!(
            production_with_literals.contains("std::env::var(\"ALEPH_CAPABILITY_DIAGNOSTICS\")")
        );
    }

    #[test]
    fn diagnostics_registration_follows_canonical_mount_readiness() {
        let src = include_str!("mod.rs").replace('\r', "");
        let production = alephcore::utils::source_scan::code_text(
            &alephcore::utils::source_scan::production_prefix(&src),
        );
        let ready = production
            .find("wait_until_ready(")
            .expect("startup must await host readiness");
        let decision = production
            .find("let diagnostics_control = startup_diagnostics_control(")
            .expect("startup must construct diagnostics after readiness");
        let registration = production
            .find("register_agent_handlers(")
            .expect("startup must pass diagnostics into registration");
        assert!(ready < decision && decision < registration);
        assert!(production.contains("Arc::clone(&projection_host)"));
        assert!(production.contains("Arc::clone(&ownership_tree)"));

        let agent_init = include_str!("builder/agent_init/mod.rs").replace('\r', "");
        let agent_production = alephcore::utils::source_scan::code_text(
            &alephcore::utils::source_scan::production_prefix(&agent_init),
        );
        assert!(agent_production.contains("diagnostics_control"));
        assert!(agent_production.contains("diagnostics_control,"));
    }

    /// Task5 H-pre wiring census. The projection host is the live consumer
    /// of the canonical `ToolHandlerRegistry` and the production requests
    /// must read the SAME registry the MCP bridge writes. The mount must
    /// therefore happen AFTER `set_mcp_tool_registry`, on the same Arc, and
    /// must await the real applied default-snapshot readiness before the
    /// bootstrap admits any consumer — a publisher-side `enqueue_snapshot`
    /// masquerading as delivery would silently boot a request loop that
    /// reads the registry's OWN state rather than a host-applied cut.
    #[test]
    fn boot_mounts_projection_host_from_canonical_registry_and_awaits_readiness() {
        let src = include_str!("mod.rs").replace('\r', "");
        let production = alephcore::utils::source_scan::production_prefix(&src);
        assert!(
            production.len() < src.len(),
            "the #[cfg(test)] split matched nothing — this test would be \
             reading its own source"
        );
        let production = alephcore::utils::source_scan::code_text(&production);

        for call in [
            "ProjectionHost::mount_with_runtime_and_events(",
            "set_projection_host(",
            "wait_until_ready(",
        ] {
            assert!(
                production.contains(call),
                "start/mod.rs must contain a production call to {call} — \
                 without it the projection host is not the runtime consumer \
                 of the canonical registry, and run-loop reads of the host \
                 either never see MCP-bridged tools or read raw publisher state"
            );
        }

        // Ordering: the mount must follow the canonical registry install,
        // so the registry the host subscribes to is the same one
        // `set_mcp_tool_registry` just exposed to the run loop.
        let install_at = production
            .find("set_mcp_tool_registry(")
            .expect("set_mcp_tool_registry call must exist (sibling census)");
        let mount_at = production
            .find("ProjectionHost::mount_with_runtime_and_events(")
            .expect(
                "ProjectionHost::mount_with_runtime_and_events call must exist (asserted above)",
            );
        let mount_call = production[mount_at..]
            .split_once(");")
            .expect("the canonical mount call must terminate")
            .0;
        assert!(production.contains("set_mcp_tool_registry(tool_registry_phase2.clone())"));
        assert!(mount_call.contains("(*tool_registry_phase2).clone()"));
        assert!(mount_call.contains("Arc::clone(&ownership_tree)"));
        assert!(production.contains("projection_host.wait_until_ready().await"));
        assert!(
            mount_at > install_at,
            "ProjectionHost::mount must be installed AFTER set_mcp_tool_registry — \
             mounting on a different registry gives the run loop and the host \
             two authorities, which is the duplicate-authority shape Task5 \
             explicitly forbids"
        );
    }

    #[test]
    fn production_startup_uses_only_the_runtime_owned_memory_reconciler() {
        let src = include_str!("mod.rs").replace('\r', "");
        let production = alephcore::utils::source_scan::production_prefix(&src);
        assert!(production.len() < src.len());
        let production = alephcore::utils::source_scan::code_text(&production);
        assert!(
            !production.contains("spawn_reconciler_daemon("),
            "server startup must not retain a second, unowned Memory reconciler"
        );

        let bundle = include_str!("../../../../memory/runtime/bundle.rs");
        let bundle = alephcore::utils::source_scan::production_prefix(bundle);
        let bundle = alephcore::utils::source_scan::code_text(&bundle);
        assert!(
            bundle.contains("spawn_owned_reconciler_daemon("),
            "the runtime bundle must retain the single production reconciler"
        );
    }

    /// Task5 shutdown census. The host must be closed BEFORE
    /// `builtin_registration_scope.take()` runs, because the scope's
    /// dispose drops the registry-owning scope and any host worker still
    /// iterating would race it. The same funnel is reached by both the
    /// orderly shutdown and a fatal `run_until_shutdown` error, so a
    /// single placement there is sufficient. The host is retained in a
    /// process slot so a missing close does not crash, but it would leak
    /// the worker tasks for the rest of the process — this guard exists
    /// so that silent removal of the close call shows up red.
    #[test]
    fn boot_closes_projection_host_before_registry_scope_dispose() {
        let src = include_str!("mod.rs").replace('\r', "");
        let production = alephcore::utils::source_scan::production_prefix(&src);
        assert!(
            production.len() < src.len(),
            "the #[cfg(test)] split matched nothing"
        );
        let production = alephcore::utils::source_scan::code_text(&production);

        let close_at = production
            .find(".cleanup_with_gateway_stop(quiesce_producers, gateway_stop)\n        .await")
            .expect("the common shutdown funnel must await its source-owned cleanup");
        let owner = include_str!("builder/startup_resources.rs");
        let owner = alephcore::utils::source_scan::code_text(
            &alephcore::utils::source_scan::production_prefix(owner),
        );
        assert!(owner.contains("close_and_await("));
        let scope_take_at = production.find("builtin_registration_scope.take()").expect(
            "builtin_registration_scope.take() must exist in production — \
                 the sibling builtin-scope dispose census depends on it",
        );
        assert!(
            close_at < scope_take_at,
            "close_and_await must run BEFORE builtin_registration_scope.take() — \
             the scope's dispose drops registry-owning state, and a host \
             worker still iterating under it would race the disposal"
        );
    }
}
