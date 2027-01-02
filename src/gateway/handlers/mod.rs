//! Request Handlers
//!
//! Handlers for processing JSON-RPC 2.0 method calls.
//!
//! ## Handler Domains
//!
//! | Domain | Description |
//! |--------|-------------|
//! | health | Health checks, ping |
//! | echo | Echo/test |
//! | version | Version info |
//! | system_info | System metrics (CPU, memory, disk, uptime) |
//! | config | Configuration management |
//! | logs | Log level control |
//! | commands | Command listing |
//! | plugins | Plugin lifecycle |
//! | services | Background service lifecycle |
//! | skills | Skills management |
//! | mcp | MCP integration |
//! | providers | AI provider management |
//! | profiles | Auth profile management |
//! | generation | Content generation |
//! | group_chat | Multi-agent group chat orchestration |
//! | agent | Agent execution |
//! | session | Session management |
//! | channel | Channel status |
//! | events | Event subscription |
//! | memory | Memory search |
//! | chat | Chat control |
//! | cron | Cron job management |
//! | exec_approvals | Exec approval management |
//! | exec_grants | Standing approval grants (list / revoke) |
//! | clarification | `ask_user` clarification pending/resolve (HITL P4) |
//! | pty | Embedded interactive terminal sessions (spawn/input/resize/close/list) |
//! | runtime | Read-only agent panel (which agent is running in which PTY session) |
//! | identity | Identity/soul management |
//! | workspace | Workspace isolation management |
//! | daemon | Daemon status, shutdown, logs |
//! | teams | Team management (list, get, disband, delete) |
//! | kanban | Structured, scope-filterable goal/loop listing for the project Kanban tab |

pub mod a2a_outbound;
pub mod acp_config;
pub mod activity;
pub mod agent;
pub mod agents;
pub mod artifacts;
pub mod auth;
pub mod behavior_config;
pub mod browser_config;
pub mod browser_viewer;
pub mod bundled_sync;
pub mod canvas;
pub mod canvas_error;
pub mod capabilities;
pub(crate) mod capability_settings;
pub mod channel;
pub mod chat;
pub(crate) mod chat_presentation;
pub mod clarification;
pub mod cluster;
pub mod commands;
pub mod config;
pub mod connect;
pub mod context_breakdown;
pub mod cron;
pub mod daemon_control;
pub mod debug;
pub mod diagnostics;
pub mod discord_panel;
pub mod echo;
pub mod embedding_providers;
pub mod events;
pub mod exec_approvals;
pub mod exec_grants;
pub mod execution_config;
pub mod fetch_config;
pub mod flow_admin;
pub mod fs;
pub mod gateway_credentials;
pub mod gateway_devices;
pub mod gateway_identity;
pub mod gateway_metrics;
pub mod gateway_ticket;
pub mod general_config;
pub mod generation_config;
pub mod generation_providers;
pub mod graph;
pub mod graph_types;
pub mod group_chat;
pub mod health;
pub mod heartbeat;
pub mod hooks_admin;
pub mod identity;
pub mod insights;
pub mod kanban;
pub mod logs;
pub mod markdown_skills;
pub mod mcp;
pub mod mcp_config;
pub mod memory;
pub mod memory_config;
pub mod memory_curated;
pub mod memory_scope;
pub mod oauth;
mod observation;
pub mod pairing;
pub mod panel_capabilities;
pub mod plugins;
pub(crate) mod pr_delegation;
pub mod projects;
pub mod projects_channel;
pub mod providers;
pub mod pty;
pub mod request_state;
pub mod rerank_config;
pub mod research;
pub mod resume;
pub mod runtimes;
pub mod search_config;
pub mod secret_migration;
pub mod secrets;
pub mod security_config;
pub mod services;
pub mod session;
pub mod workbench;
pub mod worktrees;

pub mod coordination;
pub mod dreaming;
pub mod extensions;
pub mod security_audit;
pub mod skills;
pub mod spend;
pub mod subagent;
pub mod system_hello;
pub mod system_info;
pub mod task_error;
pub mod teams;
pub mod tool_output;
pub mod tools_cancel;
pub mod tools_invoke;
pub mod tools_visibility;
pub mod trace_replay;
pub mod users;
pub mod version;
pub mod voice;
pub mod voice_turn;
pub mod wizard;
pub mod workspace;

/// Retire every live event from `from_seq` onward and, in the same store
/// transaction, close the run marker that retire would leave open — for the
/// two verbs that shorten a session log (`chat.rewind`, `session.truncate`).
/// Returns how many events this call retired.
///
/// One helper, not one call per verb: the two are twins, and the first version
/// of this rule existed only on the rewind side, which meant `/undo` produced
/// exactly the state rewind was fixed for. The derivation itself lives in
/// [`crate::session::marker_balance`]; this is the gateway glue that resolves
/// the process-wide service and answers "is a run in flight" from the
/// authoritative in-memory registry.
///
/// **`is_running` fails closed.** With no run manager wired (the CLI one-shot,
/// the Simulated build) the answer is "I cannot tell", and that may not be read
/// as "no run is live": closing the marker of a still-executing run writes a
/// `RunFinished` into the middle of it, and the real finish then lands as a
/// `FinishWithoutStart` on a session that is permanently mis-read. Leaving a
/// marker open costs one redundant candidate on the next boot; closing a live
/// one corrupts the log.
///
/// `Ok(0)` when no session service is installed (CLI one-shot, tests) — there
/// is no event log, hence nothing that could still be replayed.
///
/// # Errors
///
/// The batch did not commit: nothing was retired and nothing was appended, so
/// the caller must fail its RPC rather than realign a projection to a cut the
/// log never took.
pub(crate) async fn retire_events_and_balance(
    session_key: &crate::session::service::SessionId,
    from_seq: crate::session::events::EventSeq,
    run_manager: Option<&Arc<agent::AgentRunManager>>,
) -> Result<usize, crate::session::service::SessionError> {
    // A counted reader of the process-wide session service (T17 census).
    let Some(service) = crate::session::service::global_session_service() else {
        return Ok(0);
    };
    let running: Vec<String> = run_manager
        .map(|rm| rm.running_sessions())
        .unwrap_or_default();
    let knows_runs = run_manager.is_some();
    let out = crate::session::marker_balance::retire_from_and_close_run(
        service.as_ref(),
        session_key,
        from_seq,
        |key| !knows_runs || running.iter().any(|k| k == &key.to_key_string()),
    )
    .await?;
    if let Some(run_id) = &out.closed_run {
        tracing::debug!(
            session = %session_key.to_key_string(),
            run_id,
            "retire closed the run it would have left open"
        );
    }
    Ok(out.retired)
}

pub use config::{handle_get_full_config, handle_patch_config};
pub use identity::{IdentityHandlerContext, SharedIdentityCtx};

use crate::gateway::event_bus::GatewayEventBus;
use crate::gateway::security::store::SecurityStore;
use crate::gateway::security::SharedTokenManager;
use crate::gateway::voice::provider::VoiceProviderSupervisor;
use crate::sync_primitives::{Arc, AsyncRwLock};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use super::protocol::{
    JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS, METHOD_NOT_FOUND,
    SERVICE_UNAVAILABLE,
};

/// Build a phase-1 placeholder response indicating the named feature exists
/// but is not wired by the boot path in this build/mode. Used by
/// `HandlerRegistry::new()` to register a deterministic error in place of
/// fake-success stubs — phase-2 (boot) overrides with the real handler when
/// the dependency is available.
fn service_unavailable(req: JsonRpcRequest, reason: &'static str) -> JsonRpcResponse {
    JsonRpcResponse::error(req.id, SERVICE_UNAVAILABLE, reason.to_string())
}

/// Create an ad-hoc `CapabilityLedger` for stateless runtime handlers.
///
/// Each call loads (or creates) the ledger from `~/.aleph/runtimes/ledger.json`.
/// This avoids threading shared state through the registry while remaining correct —
/// the ledger is persisted on disk, so concurrent callers see the same data.
pub fn make_runtime_ledger(
) -> Result<Arc<AsyncRwLock<crate::runtimes::ledger::CapabilityLedger>>, String> {
    let dir = crate::runtimes::get_runtimes_dir().map_err(|e| format!("runtimes dir: {e}"))?;
    let ledger = crate::runtimes::ledger::CapabilityLedger::load_or_create(dir.join("ledger.json"));
    Ok(Arc::new(AsyncRwLock::new(ledger)))
}

/// Resolve a secret from the vault by its full key. Returns `None` on missing or error.
pub(crate) fn resolve_vault_secret(key: &str, vault: &SharedTokenManager) -> Option<String> {
    match vault.get_secret(key) {
        Ok(Some(secret)) => Some(secret.expose().to_string()),
        Ok(None) => None,
        Err(e) => {
            tracing::warn!(key = %key, error = %e, "Failed to read secret from vault");
            None
        }
    }
}

/// Normalize an optional string: trim whitespace, return None if empty.
pub(crate) fn normalize_optional_string(value: Option<String>) -> Option<String> {
    value.and_then(|v| {
        let trimmed = v.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

struct CredentialChange {
    key: String,
    previous: Option<String>,
    replacement: String,
}

impl CredentialChange {
    fn apply_all(vault: &SharedTokenManager, changes: &[Self]) -> Result<(), ()> {
        for (index, change) in changes.iter().enumerate() {
            if vault
                .store_secret(&change.key, &change.replacement)
                .is_err()
            {
                Self::restore_all(vault, &changes[..index]);
                return Err(());
            }
        }
        Ok(())
    }

    fn restore_all(vault: &SharedTokenManager, changes: &[Self]) {
        for change in changes.iter().rev() {
            let result = match &change.previous {
                Some(previous) => vault.store_secret(&change.key, previous),
                None => vault.delete_secret(&change.key).map(|_| ()),
            };
            if result.is_err() {
                tracing::error!(key = %change.key, "Could not restore credential after failed save");
            }
        }
    }
}

/// Decode an optional patch field while keeping explicit null distinct from omission.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(serde::Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
enum ConnectionTestMode {
    #[default]
    Legacy,
    Draft,
    Saved,
}

/// Remove every occurrence of `name` from a fallback/failover chain,
/// returning `true` when the chain actually changed.
///
/// Provider and search-backend deletion call this so a removed provider does
/// not linger as a dangling chain reference. An orphan chain entry is skipped
/// at chain-build time, but it silently survives in the config file — which
/// surprised operators who deleted a provider from the panel and still saw it
/// in `[fallback_provider].chain`.
pub(crate) fn remove_from_chain(chain: &mut Vec<String>, name: &str) -> bool {
    let before = chain.len();
    chain.retain(|entry| entry != name);
    chain.len() != before
}

/// Parse and deserialize JSON-RPC request params into a typed struct.
///
/// Returns `Err(JsonRpcResponse)` with `INVALID_PARAMS` on missing or
/// malformed params — callers can early-return this directly.
// JsonRpcResponse is 152+ bytes but boxing it would complicate all handler call sites
#[allow(clippy::result_large_err)]
pub(crate) fn parse_params<T: serde::de::DeserializeOwned>(
    request: &JsonRpcRequest,
) -> Result<T, JsonRpcResponse> {
    match &request.params {
        Some(p) => serde_json::from_value(p.clone()).map_err(|e| {
            JsonRpcResponse::error(
                request.id.clone(),
                INVALID_PARAMS,
                format!("Invalid params: {e}"),
            )
        }),
        None => Err(JsonRpcResponse::error(
            request.id.clone(),
            INVALID_PARAMS,
            "Missing params",
        )),
    }
}

/// Type alias for async handler functions
pub type RpcHandler =
    dyn Fn(JsonRpcRequest) -> Pin<Box<dyn Future<Output = JsonRpcResponse> + Send>> + Send + Sync;
pub type HandlerFn = Arc<RpcHandler>;

type VoiceHandlerFn = Arc<
    dyn Fn(
            JsonRpcRequest,
            voice_turn::VoiceRequestContext,
        ) -> Pin<Box<dyn Future<Output = JsonRpcResponse> + Send>>
        + Send
        + Sync,
>;

enum RegisteredHandler {
    Plain(HandlerFn),
    ChatSendWithEngine(HandlerFn),
    Placeholder(HandlerFn),
    Voice(VoiceHandlerFn),
    Fallback(i32, &'static str),
}

/// Registry for JSON-RPC method handlers
///
/// Maps method names to their handler functions. Handlers are invoked
/// asynchronously when a request with a matching method is received.
pub struct HandlerRegistry {
    collaboration: Option<std::sync::Weak<crate::capability::zahir_facade::ZahirFacade>>,
    handlers: HashMap<String, RegisteredHandler>,
    voice: Option<Arc<VoiceProviderSupervisor>>,
    plugin_sessions: Option<plugins::PluginSessions>,
}

impl HandlerRegistry {
    pub fn install_plugin_sessions(
        &mut self,
        store: Arc<dyn crate::gateway::session_store::SessionStore>,
        runs: Arc<agent::AgentRunManager>,
    ) {
        self.plugin_sessions = Some(plugins::PluginSessions { store, runs });
    }

    pub fn install_voice_provider(&mut self, voice: Arc<VoiceProviderSupervisor>) {
        let status = voice.clone();
        let registry = self;
        registry.register("voice.status", move |req| {
            let status = status.status();
            async move { JsonRpcResponse::success(req.id, serde_json::json!(status)) }
        });
        let restart = voice.clone();
        registry.register("voice.restart", move |req| {
            let restart = restart.clone();
            async move {
                match restart.restart().await {
                    Ok(()) => JsonRpcResponse::success(req.id, serde_json::json!(restart.status())),
                    Err(error) => {
                        tracing::warn!(%error, "Voice restart did not complete");
                        service_unavailable(req, "voice_restart_unavailable")
                    }
                }
            }
        });
        registry.voice = Some(voice);
    }

    /// Create a new handler registry with built-in handlers
    pub fn new() -> Self {
        let mut registry: HandlerRegistry = Self::empty();

        // Register built-in handlers
        worktrees::register(&mut registry);
        registry.register("health", health::handle);
        registry.register("echo", echo::handle);
        registry.register("version", version::handle);
        registry.register("system.info", system_info::handle);
        registry.register("system.hello", system_hello::handle);
        registry.register("request.state", request_state::handle);

        // Config handlers (schema is stateless)
        registry.register("config.schema", config::handle_schema);
        registry.register("capabilities.describe", capabilities::handle);
        registry.register(
            "capabilities.terminal.invoke",
            capabilities::handle_terminal_invoke,
        );

        // Logs handlers
        registry.register("logs.getLevel", logs::handle_get_level);
        registry.register("logs.setLevel", logs::handle_set_level);
        registry.register("logs.getDirectory", logs::handle_get_directory);

        // Commands handlers
        //
        // This base registration is a ToolCatalog-less fallback: it is
        // overridden at startup (see agent_init) with the registry-backed
        // `handle_list_from_registry`. Without the registry we cannot enumerate
        // commands, so return an empty list rather than phantom built-ins that
        // would not actually resolve.
        registry.register("commands.list", |req| async move {
            JsonRpcResponse::success(req.id, serde_json::json!({ "commands": [] }))
        });

        // User-level hooks file admin (`~/.aleph/hooks.json`).
        // No context needed — the handlers reach the extension manager
        // via the process-global accessor.
        registry.register("hooks.list", hooks_admin::handle_hooks_list);
        registry.register("hooks.add", hooks_admin::handle_hooks_add);
        registry.register("hooks.remove", hooks_admin::handle_hooks_remove);
        registry.register("hooks.reload", hooks_admin::handle_hooks_reload);
        registry.register("hooks.events", hooks_admin::handle_hooks_events);
        registry.register("hooks.registry", hooks_admin::handle_hooks_registry);

        // Plugin handlers (plural — this is the namespace every client calls: Panel, CLI, qa)
        registry.register("plugins.list", plugins::handle_list);
        registry.register("plugins.install", plugins::handle_install);
        registry.register("plugins.installFromZip", plugins::handle_install_from_zip);
        registry.register("plugins.uninstall", plugins::handle_uninstall);
        registry.register("plugins.enable", plugins::handle_enable);
        registry.register("plugins.disable", plugins::handle_disable);
        registry.register("plugins.callTool", plugins::handle_call_tool);
        registry.register("plugins.callAgent", plugins::handle_call_agent);

        // Plugin handlers (singular — only the verbs that have a client; the rest were cut 2026-09-20)
        registry.register("plugin.install", plugins::handle_install_unified);
        registry.register("plugin.uninstall", plugins::handle_uninstall);
        registry.register("plugin.update", plugins::handle_update);
        registry.register("plugin.reload", plugins::handle_reload);

        // Plugin marketplace handlers
        registry.register("plugin.marketplace.list", plugins::handle_marketplace_list);
        // `list` returns the registrations; `browse` returns what is inside
        // them. Without the second one, installing by name required already
        // knowing the name.
        registry.register(
            "plugin.marketplace.browse",
            plugins::handle_marketplace_browse,
        );
        registry.register("plugin.marketplace.add", plugins::handle_marketplace_add);
        registry.register(
            "plugin.marketplace.update",
            plugins::handle_marketplace_update,
        );
        registry.register(
            "plugin.marketplace.remove",
            plugins::handle_marketplace_remove,
        );
        registry.register(
            "plugin.marketplace.install",
            plugins::handle_marketplace_install,
        );

        registry.register("panel.capabilities.snapshot", panel_capabilities::handle);
        registry.register("panel.project.select", panel_capabilities::handle_scoped);
        registry.register(
            aleph_protocol::panel::PANEL_MODULE_CHUNK_METHOD,
            panel_capabilities::handle_scoped,
        );

        // Service handlers
        registry.register("services.start", services::handle_start);
        registry.register("services.stop", services::handle_stop);
        registry.register("services.list", services::handle_list);
        registry.register("services.status", services::handle_status);

        // Mounted terminal handlers replace these static registrations.
        for method in [
            "pty.input",
            "pty.resize",
            "pty.close",
            "pty.list",
            "pty.attach",
        ] {
            registry.register(method, |request| async move {
                JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    "terminal source unavailable".to_owned(),
                )
            });
        }

        // Heartbeat handlers — real handlers wired with HeartbeatService in Gateway startup.

        // Chat handlers (placeholders - actual handlers wired in Gateway::new())
        registry.register("chat.send", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "chat.send requires Gateway runtime - use Gateway::new()".to_string(),
            )
        });
        registry.register("chat.abort", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "chat.abort requires Gateway runtime - use Gateway::new()".to_string(),
            )
        });
        registry.register("chat.models.list", |req| async move {
            chat::handle_models_list(req)
        });

        registry.register("chat.history", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "chat.history requires Gateway runtime - use Gateway::new()".to_string(),
            )
        });
        registry.register("chat.clear", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "chat.clear requires Gateway runtime - use Gateway::new()".to_string(),
            )
        });

        // Prompt breakdown (requires SessionStore -- placeholder). Phase-2
        // registration lives beside `session.usage` in the start builder; this
        // line is what keeps the method EXISTING, with a reason, on any boot
        // path that never reaches it. Fail-closed with a reason, never absent.
        registry.register("context.breakdown", |req| async move {
            service_unavailable(
                req,
                "context.breakdown requires SessionStore (boot phase 2)",
            )
        });

        // Session usage (requires SessionStore -- placeholder)
        registry.register("session.usage", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "session.usage requires SessionStore — wire in Gateway startup".to_string(),
            )
        });

        // Session compact (requires SessionStore — placeholder). Manual
        // compaction itself still operates on the session *event log* (the
        // source the prompt is rebuilt from) through process-wide handles,
        // not the `messages` read projection — but the RPC now also needs
        // the store for the P1 visibility gate (the response discloses the
        // addressed session's real conversation summary), so this can no
        // longer be registered for real without one. See `builder/handlers/
        // session.rs::register_session_handlers` for the wired version.
        registry.register("session.compact", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "session.compact requires SessionStore — wire in Gateway startup".to_string(),
            )
        });

        // Session truncate (requires SessionStore — placeholder)
        registry.register("session.truncate", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "session.truncate requires SessionStore — wire in Gateway startup".to_string(),
            )
        });

        // Memory session management handlers (placeholders - wired with MarkdownSessionStore at boot)
        registry.register("memory.sessions.list", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "memory.sessions.list requires MarkdownSessionStore — wire in Gateway startup"
                    .to_string(),
            )
        });
        registry.register("memory.sessions.get", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "memory.sessions.get requires MarkdownSessionStore — wire in Gateway startup"
                    .to_string(),
            )
        });
        registry.register("memory.sessions.search", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "memory.sessions.search requires MarkdownSessionStore — wire in Gateway startup"
                    .to_string(),
            )
        });
        registry.register("memory.sessions.update_compression", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "memory.sessions.update_compression requires MarkdownSessionStore — wire in Gateway startup".to_string(),
            )
        });

        // Unified skill management (via SkillSystem)
        registry.register("skills.status", skills::handle_status);
        registry.register("skills.refresh", skills::handle_refresh);
        registry.register("skills.update", skills::handle_update);
        registry.register("skills.install_dep", skills::handle_install_dep);
        registry.register("skills.remove", skills::handle_remove);
        registry.register("skills.install", markdown_skills::handle_install);
        registry.register("bundled.sync", bundled_sync::handle_sync);

        // Identity handlers (identity.get/set/clear/list) are wired against the
        // live agent identity directory via `SharedIdentityCtx` by
        // `register_identity_handlers` at server boot. No placeholder is
        // registered here: an unwired registry correctly reports
        // METHOD_NOT_FOUND rather than a misleading stub error.

        // Workspace handlers (placeholders - actual handlers wired with AgentEnvStore)
        registry.register("workspace.create", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "workspace.create requires AgentEnvStore - wire Gateway runtime first".to_string(),
            )
        });
        registry.register("workspace.list", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "workspace.list requires AgentEnvStore - wire Gateway runtime first".to_string(),
            )
        });
        registry.register("workspace.get", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "workspace.get requires AgentEnvStore - wire Gateway runtime first".to_string(),
            )
        });
        registry.register("workspace.update", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "workspace.update requires AgentEnvStore - wire Gateway runtime first".to_string(),
            )
        });
        registry.register("workspace.archive", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "workspace.archive requires AgentEnvStore - wire Gateway runtime first".to_string(),
            )
        });
        registry.register("workspace.unarchive", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "workspace.unarchive requires AgentEnvStore - wire Gateway runtime first"
                    .to_string(),
            )
        });
        registry.register("channels.set_agent", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "channels.set_agent requires AgentEnvStore - wire Gateway runtime first"
                    .to_string(),
            )
        });
        registry.register("agents.bindings", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "agents.bindings requires AgentEnvStore - wire Gateway runtime first".to_string(),
            )
        });

        // The principal registry these defaults share. ONE instance for both
        // the `projects.*` and `users.*` blocks below: the roster verbs reject
        // a member id that names no active principal, so wiring them to a
        // different users table than `users.list` serves would make a test
        // harness contradict itself. Fresh in-memory (owner auto-bootstrapped
        // by `SecurityStore::in_memory()`); real wiring at boot uses the SAME
        // Arc as connect auth (see `commands/start/mod.rs`).
        let default_security_store = Arc::new(
            SecurityStore::in_memory().expect("in-memory SecurityStore for default registrations"),
        );

        // Project catalogue — backed by `~/.aleph/data/projects.db`. Every
        // consumer shares ONE connection (`ProjectStore::shared`); an ad-hoc
        // per-closure store would open its own connection and race for the
        // SQLite write lock. Real wiring happens in
        // `register_projects_handlers`; this default registration keeps
        // `projects.*` usable in test harnesses that boot via
        // `HandlerRegistry::new()` directly (under `cfg(test)` the shared
        // handle is in-memory, so this never touches the developer's home).
        //
        // `default_event_bus` is inert like `default_security_store` — this
        // registry has no live subscriber, so a `projects.changed` frame
        // published through it goes nowhere. Real wiring uses the SAME
        // `GatewayEventBus` the socket layer forwards from (see
        // `commands/start/mod.rs`).
        {
            let default_store = crate::projects::ProjectStore::shared();
            let default_event_bus = Arc::new(GatewayEventBus::new());
            let s = default_store.clone();
            let u = default_security_store.clone();
            registry.register("projects.list", move |req| {
                let s = s.clone();
                let u = u.clone();
                async move { projects::handle_list(req, s, u).await }
            });
            let s = default_store.clone();
            let u = default_security_store.clone();
            let b = default_event_bus.clone();
            registry.register("projects.add", move |req| {
                let s = s.clone();
                let u = u.clone();
                let b = b.clone();
                async move { projects::handle_add(req, s, u, b).await }
            });
            let s = default_store.clone();
            let u = default_security_store.clone();
            let b = default_event_bus.clone();
            registry.register("projects.create_blank", move |req| {
                let s = s.clone();
                let u = u.clone();
                let b = b.clone();
                async move { projects::handle_create_blank(req, s, u, b, None).await }
            });
            let s = default_store.clone();
            let u = default_security_store.clone();
            let b = default_event_bus.clone();
            registry.register("projects.remove", move |req| {
                let s = s.clone();
                let u = u.clone();
                let b = b.clone();
                async move { projects::handle_remove(req, s, u, b).await }
            });
            let s = default_store.clone();
            registry.register("projects.touch", move |req| {
                let s = s.clone();
                async move { projects::handle_touch(req, s).await }
            });
            let s = default_store.clone();
            let u = default_security_store.clone();
            registry.register("projects.get", move |req| {
                let s = s.clone();
                let u = u.clone();
                async move { projects::handle_get(req, s, u).await }
            });
            let s = default_store.clone();
            let u = default_security_store.clone();
            let b = default_event_bus.clone();
            registry.register("projects.create", move |req| {
                let s = s.clone();
                let u = u.clone();
                let b = b.clone();
                async move { projects::handle_create(req, s, u, b).await }
            });
            let s = default_store.clone();
            let u = default_security_store.clone();
            let b = default_event_bus.clone();
            registry.register("projects.rename", move |req| {
                let s = s.clone();
                let u = u.clone();
                let b = b.clone();
                async move { projects::handle_rename(req, s, u, b).await }
            });
            let s = default_store.clone();
            let u = default_security_store.clone();
            let b = default_event_bus.clone();
            registry.register("projects.archive", move |req| {
                let s = s.clone();
                let u = u.clone();
                let b = b.clone();
                async move { projects::handle_archive(req, s, u, b).await }
            });
            let s = default_store.clone();
            let u = default_security_store.clone();
            let b = default_event_bus.clone();
            registry.register("projects.bind_workspace", move |req| {
                let s = s.clone();
                let u = u.clone();
                let b = b.clone();
                async move { projects::handle_bind_workspace(req, s, u, b).await }
            });
            let s = default_store.clone();
            let u = default_security_store.clone();
            let b = default_event_bus.clone();
            registry.register("projects.member.add", move |req| {
                let s = s.clone();
                let u = u.clone();
                let b = b.clone();
                async move { projects::handle_member_add(req, s, u, b).await }
            });
            let s = default_store.clone();
            let u = default_security_store.clone();
            let b = default_event_bus.clone();
            registry.register("projects.member.remove", move |req| {
                let s = s.clone();
                let u = u.clone();
                let b = b.clone();
                async move { projects::handle_member_remove(req, s, u, b).await }
            });
            let s = default_store.clone();
            registry.register("projects.member.list", move |req| {
                let s = s.clone();
                async move { projects::handle_member_list(req, s).await }
            });
            let s = default_store.clone();
            registry.register("projects.workspace.list", move |req| {
                let s = s.clone();
                async move { projects::handle_workspace_list(req, s).await }
            });
            let s = default_store.clone();
            registry.register("projects.workspace.read", move |req| {
                let s = s.clone();
                async move { projects::handle_workspace_read(req, s).await }
            });
            let s = default_store.clone();
            registry.register("projects.room_session", move |req| {
                let s = s.clone();
                async move { projects::handle_room_session(req, s).await }
            });

            // `projects.channel.*` — room ⟷ channel-conversation bindings.
            //
            // `bind` is the one verb in this family that also needs a
            // `SessionStore` (it rescopes the conversation's existing
            // transcript into the room), and this registry structurally has
            // none — so it takes the same placeholder shape `session.usage` /
            // `session.compact` / `session.truncate` take above, and is
            // registered for real in `register_projects_handlers` at boot.
            // Registering it here anyway is not decoration: the method-name
            // census scrapes registration literals, and a `bind` that existed
            // only in the boot path would be invisible to the `unbind`/`list`
            // half of the sweep that runs against this file.
            //
            // `bind` and `unbind` are admin-gated in `method_admin`; the gate
            // is enforced upstream at `process_request`, not here.
            registry.register("projects.channel.bind", |req| async move {
                service_unavailable(
                    req,
                    "projects.channel.bind requires SessionStore — wire in Gateway startup",
                )
            });
            let s = default_store.clone();
            let b = default_event_bus;
            registry.register("projects.channel.unbind", move |req| {
                let s = s.clone();
                let b = b.clone();
                async move { projects_channel::handle_unbind(req, s, b).await }
            });
            let s = default_store;
            registry.register("projects.channel.list", move |req| {
                let s = s.clone();
                async move { projects_channel::handle_list(req, s).await }
            });
        }

        // User (principal) catalogue — backed by `SecurityStore`'s `users`
        // table (Task 1 of the P0 identity foundation). Shares
        // `default_security_store` with the `projects.*` block above — this
        // keeps `users.*` usable in test harnesses that boot via
        // `HandlerRegistry::new()` directly. Real wiring happens at boot with
        // the SAME `SecurityStore` Arc used for connect auth, and the real
        // connection map / event bus for the deactivation device kick (see
        // `commands/start/mod.rs`).
        {
            let default_store = default_security_store;
            let default_kick = users::UserDeactivationKick {
                connections: Arc::new(AsyncRwLock::new(HashMap::new())),
                event_bus: Arc::new(GatewayEventBus::new()),
                // Inert like its two siblings above: this registry has no
                // channel axis, so there is nothing for deactivation to
                // withdraw. Boot re-registers `users.update` against the same
                // store the inbound router and `channel.pairing.*` share.
                pairing: Arc::new(
                    crate::gateway::pairing_store::SqlitePairingStore::in_memory()
                        .expect("in-memory PairingStore for default registrations"),
                ),
                // Inert: no browser live runtime in the default registry.
                browser_viewer_grants: Default::default(),
            };
            let s = default_store.clone();
            registry.register("users.me", move |req| {
                let s = s.clone();
                async move { users::handle_me(req, s).await }
            });
            let s = default_store.clone();
            registry.register("users.list", move |req| {
                let s = s.clone();
                async move { users::handle_list(req, s).await }
            });
            let s = default_store.clone();
            // The same project catalogue the `projects.*` block above shares
            // (`ProjectStore::shared()`), so the room ids in a dossier and
            // the rooms `projects.list` serves are one table, not two.
            let detail_ctx = users::UserDetailContext {
                projects: crate::projects::ProjectStore::shared(),
            };
            registry.register("users.get", move |req| {
                let s = s.clone();
                let ctx = detail_ctx.clone();
                async move { users::handle_get(req, s, ctx).await }
            });
            let s = default_store.clone();
            registry.register("users.create", move |req| {
                let s = s.clone();
                async move { users::handle_create(req, s).await }
            });
            let s = default_store;
            let kick = default_kick;
            registry.register("users.update", move |req| {
                let s = s.clone();
                let kick = kick.clone();
                async move { users::handle_update(req, s, kick).await }
            });
        }

        // Group Chat handlers (placeholders - actual handlers wired with GroupChatOrchestrator)
        registry.register("group_chat.start", group_chat::handle_start_placeholder);
        registry.register(
            "group_chat.continue",
            group_chat::handle_continue_placeholder,
        );
        registry.register("group_chat.mention", group_chat::handle_mention_placeholder);
        registry.register("group_chat.end", group_chat::handle_end_placeholder);
        registry.register("group_chat.list", group_chat::handle_list_placeholder);
        registry.register("group_chat.history", group_chat::handle_history_placeholder);

        // Daemon control handlers
        // daemon.logs is stateless (reads from filesystem) — register directly
        registry.register("daemon.logs", daemon_control::handle_logs);
        // Phase-1 placeholders — agent_init.rs overrides at boot.
        registry.register("trace.list", |req| async move {
            service_unavailable(req, "trace.list requires state database (boot phase 2)")
        });
        registry.register("trace.get", |req| async move {
            service_unavailable(req, "trace.get requires state database (boot phase 2)")
        });
        // Its sibling needs no state database — only a SessionStore, which
        // this stateless phase-1 registry does not hold either. The Simulated
        // execution branch never reaches `register_trace_handlers`, so without
        // this line the method would not exist at all there.
        registry.register("trace.tool_output", |req| async move {
            service_unavailable(
                req,
                "trace.tool_output requires SessionStore (boot phase 2)",
            )
        });
        registry.register("gateway.identity.get", |req| async move {
            service_unavailable(
                req,
                "gateway.identity.get requires gateway state (boot phase 2)",
            )
        });
        registry.register("gateway.metrics.lanes", |req| async move {
            service_unavailable(
                req,
                "gateway.metrics.lanes requires LaneManager (boot phase 2)",
            )
        });
        registry.register("gateway.metrics.run_concurrency", |req| async move {
            service_unavailable(
                req,
                "gateway.metrics.run_concurrency requires AgentRunManager (boot phase 2)",
            )
        });
        registry.register("gateway.credentials", |req| async move {
            service_unavailable(
                req,
                "gateway.credentials requires gateway config (boot phase 2)",
            )
        });
        // Whiteboard canvas family — the real handlers need the boot-built
        // `CanvasStore` (rooted at `utils::paths::get_canvas_root()`, wired
        // with the event bus); `register_canvas_handlers` overrides at boot.
        // Deterministic placeholders keep the family honest in harnesses
        // that construct a registry without booting.
        for method in [
            "canvas.create",
            "canvas.list",
            "canvas.get",
            "canvas.apply",
            "canvas.delete",
            "canvas.asset.put",
            "canvas.asset.get",
            "canvas.asset.read_chunk",
            "canvas.selection.set",
        ] {
            registry.handlers.insert(
                method.into(),
                RegisteredHandler::Fallback(
                    SERVICE_UNAVAILABLE,
                    "canvas.* requires CanvasStore (boot phase 2)",
                ),
            );
        }
        // daemon.status and daemon.shutdown need runtime state — placeholders
        registry.register("daemon.status", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "daemon.status requires runtime state — wire in Gateway startup".to_string(),
            )
        });
        registry.register("daemon.shutdown", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "daemon.shutdown requires runtime state — wire in Gateway startup".to_string(),
            )
        });

        // Team management handlers (placeholders — actual handlers wired with TeamStore in Gateway startup)
        registry.handlers.insert(
            "teams.list".into(),
            RegisteredHandler::Fallback(
                INTERNAL_ERROR,
                "teams.list requires TeamStore — wire in Gateway startup",
            ),
        );
        registry.register("teams.get", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "teams.get requires TeamStore — wire in Gateway startup".to_string(),
            )
        });
        registry.register("teams.disband", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "teams.disband requires TeamStore — wire in Gateway startup".to_string(),
            )
        });
        registry.register("teams.delete", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "teams.delete requires TeamStore — wire in Gateway startup".to_string(),
            )
        });
        registry.register("agents.teams", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "agents.teams requires TeamStore — wire in Gateway startup".to_string(),
            )
        });
        registry.handlers.insert(
            "teams.list_tasks".into(),
            RegisteredHandler::Fallback(
                INTERNAL_ERROR,
                "teams.list_tasks requires CoordTaskStore — wire in Gateway startup",
            ),
        );
        registry.register("teams.update_task", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "teams.update_task requires CoordTaskStore — wire in Gateway startup".to_string(),
            )
        });
        registry.register("teams.create_task", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "teams.create_task requires CoordTaskStore — wire in Gateway startup".to_string(),
            )
        });
        registry.register("teams.usage", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "teams.usage requires TeamStore + state.db — wire in Gateway startup".to_string(),
            )
        });

        // Runtime capability handlers (ad-hoc ledger per call — no shared state required)
        registry.register("runtimes.list", |req| async move {
            let ledger = match make_runtime_ledger() {
                Ok(l) => l,
                Err(e) => return JsonRpcResponse::error(req.id, INTERNAL_ERROR, e),
            };
            runtimes::handle_list(req, ledger).await
        });
        registry.register("runtimes.refresh", |req| async move {
            let ledger = match make_runtime_ledger() {
                Ok(l) => l,
                Err(e) => return JsonRpcResponse::error(req.id, INTERNAL_ERROR, e),
            };
            runtimes::handle_refresh(req, ledger).await
        });
        // runtimes.install needs event_bus — placeholder wired in Gateway startup
        registry.register("runtimes.install", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "runtimes.install requires event_bus — wire in Gateway startup".to_string(),
            )
        });

        // Graph visualization handlers (backed by NoteStore — Knowledge Notes are
        // the source of truth) are wired at Gateway boot in
        // `register_graph_handlers` (agent_init), which needs the live
        // `MemoryBackend` / `NoteIndexer`. No placeholder is registered here: an
        // unwired registry correctly reports METHOD_NOT_FOUND rather than a
        // misleading stub error (see B7 cleanup — the previous placeholders were
        // dead code, always overridden before any request could reach them).

        // Tools visibility handlers — phase-1 placeholders; agent_init.rs overrides at boot.
        registry.register("tools.catalog", |req| async move {
            service_unavailable(req, "tools.catalog requires ToolRegistry (boot phase 2)")
        });
        registry.register("tools.effective", |req| async move {
            service_unavailable(req, "tools.effective requires ToolRegistry (boot phase 2)")
        });
        registry.register("tools.invoke", |req| async move {
            service_unavailable(req, "tools.invoke requires ToolRegistry (boot phase 2)")
        });

        // Dreaming admin handler — bypasses scheduler for deterministic E2E.
        // The handler always reads DREAM_DAEMON (a OnceCell) so it does not
        // need two-phase wiring; if the daemon was never initialized (memory
        // disabled or simulated mode), it simply returns an error.
        registry.register("dreaming.run_now", dreaming::handle_run_now);

        // Kanban data plane — structured goal/loop listing for the project
        // Kanban tab (design doc 2026-08-24-multiuser-teamchat-p3 §B1). Both
        // read a process-global store (`goal::global()` / `looping::global()`,
        // installed unconditionally at boot) so, like `dreaming.run_now`
        // above, they need no two-phase wiring. See `kanban.rs`'s module doc
        // for the `scope_id` filter's visibility rule.
        registry.register("goal.list", kanban::handle_list);
        registry.register("loop.list", kanban::handle_loop_list);
        registry.register("loop.wakeup.manage", kanban::handle_loop_wakeup_manage);

        // Background sub-agent tree snapshot — reads the process-global
        // BackgroundAgentTracker (no per-boot state), but P1 (spec §11-1c)
        // added a SessionStore dependency for per-user visibility filtering,
        // so this is now a phase-1 placeholder like the others below;
        // `register_artifact_handlers`-adjacent wiring overrides it at boot
        // phase 2 once the store exists. Backs the panel's cold-start; live
        // deltas arrive via the `run.subagent_tree` relay.
        registry.handlers.insert(
            "subagent.tree".into(),
            RegisteredHandler::Fallback(
                SERVICE_UNAVAILABLE,
                "subagent.tree requires SessionStore (boot phase 2)",
            ),
        );

        // Insights introspection handler — needs MemoryBackend; the real
        // handler is wired in Gateway startup (register_memory_handlers).
        registry.register("insights.tools", |req| async move {
            service_unavailable(req, "insights.tools requires MemoryBackend (boot phase 2)")
        });

        // Its sibling from the same registration function, which had no
        // phase-1 placeholder: before boot phase 2 it answered
        // METHOD_NOT_FOUND, which a client reads as "this core is too old to
        // have dream insights" rather than "ask again in a moment". Two
        // methods registered side by side should not disagree about what
        // "not ready yet" looks like.
        registry.register("dreaming.list_insights", |req| async move {
            service_unavailable(
                req,
                "dreaming.list_insights requires MemoryBackend (boot phase 2)",
            )
        });

        // Agent management handlers (placeholders — actual handlers wired with AgentManager)
        registry.handlers.insert(
            "agents.list".into(),
            RegisteredHandler::Fallback(
                INTERNAL_ERROR,
                "agents.list requires AgentManager — wire in Gateway startup",
            ),
        );
        registry.register("agents.get", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "agents.get requires AgentManager — wire in Gateway startup".to_string(),
            )
        });
        registry.register("agents.create", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "agents.create requires AgentManager — wire in Gateway startup".to_string(),
            )
        });
        registry.register("agents.update", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "agents.update requires AgentManager — wire in Gateway startup".to_string(),
            )
        });
        registry.register("agents.delete", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "agents.delete requires AgentManager — wire in Gateway startup".to_string(),
            )
        });
        registry.register("agents.set_default", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "agents.set_default requires AgentManager — wire in Gateway startup".to_string(),
            )
        });
        registry.register("agents.files.list", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "agents.files.list requires AgentManager — wire in Gateway startup".to_string(),
            )
        });
        registry.register("agents.files.get", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "agents.files.get requires AgentManager — wire in Gateway startup".to_string(),
            )
        });
        registry.register("agents.files.set", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "agents.files.set requires AgentManager — wire in Gateway startup".to_string(),
            )
        });
        registry.register("agents.files.delete", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "agents.files.delete requires AgentManager — wire in Gateway startup".to_string(),
            )
        });
        registry.register("agents.tools_schema", |req| async move {
            JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                "agents.tools_schema requires initialization — wire in Gateway startup".to_string(),
            )
        });

        // Wizard — phase-1 stubs; boot path replaces with real handlers via install_wizard_handlers
        for method in [
            "wizard.firstAIStatus",
            "wizard.discoverLocal",
            "wizard.connectFirstAI",
            "wizard.start",
            "wizard.next",
            "wizard.answer",
            "wizard.cancel",
            "wizard.status",
        ] {
            registry.register(method, |req| async move {
                service_unavailable(req, "wizard manager not yet initialised")
            });
        }

        // Phase-one placeholders must never become callable capabilities.
        for (method, handler) in &mut registry.handlers {
            if is_collaboration_method(method)
                || matches!(method.as_str(), "chat.send" | "chat.history")
            {
                if let RegisteredHandler::Plain(stub) = handler {
                    *handler = RegisteredHandler::Placeholder(stub.clone());
                }
            }
        }
        registry
    }

    pub(crate) fn collaboration_operations(
        &self,
        owns: fn(&str) -> bool,
    ) -> Vec<crate::capability::collaboration::Operation> {
        let mut operations: Vec<_> = self
            .handlers
            .iter()
            .filter_map(|(method, handler)| match handler {
                RegisteredHandler::Plain(handler) if owns(method) => {
                    Some(crate::capability::collaboration::Operation {
                        method: method.clone(),
                        handler: Arc::downgrade(handler),
                    })
                }
                _ => None,
            })
            .collect();
        operations.sort_by(|a, b| a.method.cmp(&b.method));
        operations
    }

    pub(crate) fn bind_operation(
        &self,
        method: &str,
    ) -> Result<
        crate::capability::collaboration::BoundOperation,
        crate::capability::facade::ResolveError,
    > {
        use crate::capability::facade::ResolveError;
        let Some(RegisteredHandler::Plain(handler)) = self.handlers.get(method) else {
            return Err(ResolveError::Unknown);
        };
        let facade = self
            .collaboration
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .ok_or(ResolveError::Unknown)?;
        facade.bind_collaboration(method, handler)
    }

    pub(crate) fn bind_collaboration_facade(
        &mut self,
        facade: &Arc<crate::capability::zahir_facade::ZahirFacade>,
    ) {
        self.collaboration = Some(Arc::downgrade(facade));
    }

    /// Overlay real wizard handlers — call from the boot path once the
    /// session manager exists.
    pub fn install_wizard_handlers(
        &mut self,
        manager: Arc<crate::gateway::handlers::wizard::WizardSessionManager>,
    ) {
        for (name, handler) in crate::gateway::handlers::wizard::handlers(manager) {
            self.handlers
                .insert(name.to_string(), RegisteredHandler::Plain(handler));
        }
    }

    /// Create an empty handler registry
    #[must_use]
    pub fn empty() -> Self {
        Self {
            collaboration: None,
            handlers: HashMap::new(),
            voice: None,
            plugin_sessions: None,
        }
    }

    pub fn register_pr_delegation(
        &mut self,
        _running: &crate::tasks::pr_delegation::bootstrap::Running,
    ) {
        self.register("pr.delegation.manage", |request| async move {
            use crate::tasks::pr_delegation::control;
            let Ok(op) = serde_json::from_value(request.params.unwrap_or_default()) else {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    "Invalid PR delegation version, action or parameters",
                );
            };
            let result = control::invoke_rpc(op)
                .await
                .unwrap_or_else(control::failure);
            JsonRpcResponse::success(request.id, serde_json::json!(result))
        });
    }

    /// Register a handler for a method
    ///
    /// # Arguments
    ///
    /// * `method` - The method name to handle
    /// * `handler` - An async function that takes a request and returns a response
    pub fn register<F, Fut>(&mut self, method: &str, handler: F)
    where
        F: Fn(JsonRpcRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = JsonRpcResponse> + Send + 'static,
    {
        self.handlers.insert(
            method.to_string(),
            RegisteredHandler::Plain(Arc::new(move |req| Box::pin(handler(req)))),
        );
    }

    /// Mount the execution engine's `chat.send`, which accepts structured workspace feedback.
    pub fn register_engine_chat_send<F, Fut>(&mut self, handler: F)
    where
        F: Fn(JsonRpcRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = JsonRpcResponse> + Send + 'static,
    {
        self.handlers.insert(
            "chat.send".to_string(),
            RegisteredHandler::ChatSendWithEngine(Arc::new(move |req| Box::pin(handler(req)))),
        );
    }

    pub(crate) fn register_with_voice_context<F, Fut>(&mut self, method: &str, handler: F)
    where
        F: Fn(JsonRpcRequest, voice_turn::VoiceRequestContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = JsonRpcResponse> + Send + 'static,
    {
        self.handlers.insert(
            method.to_string(),
            RegisteredHandler::Voice(Arc::new(move |req, context| {
                Box::pin(handler(req, context))
            })),
        );
    }

    /// Unregister a handler
    ///
    /// # Arguments
    ///
    /// * `method` - The method name to unregister
    ///
    /// # Returns
    ///
    /// `true` if a handler was removed
    pub fn unregister(&mut self, method: &str) -> bool {
        let removed = self.handlers.remove(method);
        if let Some(RegisteredHandler::Plain(handler)) = &removed {
            if let Some(facade) = self
                .collaboration
                .as_ref()
                .and_then(std::sync::Weak::upgrade)
            {
                facade.withdraw_operation(method, handler);
            }
        }
        removed.is_some()
    }

    /// Handle a request by dispatching to the appropriate handler
    ///
    /// # Arguments
    ///
    /// * `request` - The JSON-RPC request to handle
    ///
    /// # Returns
    ///
    /// The response from the handler, or a method not found error
    pub async fn handle(&self, request: &JsonRpcRequest) -> JsonRpcResponse {
        self.handle_with_context(request, None, None).await
    }

    pub(crate) async fn handle_with_context(
        &self,
        request: &JsonRpcRequest,
        panel_context: Option<&crate::gateway::panel_project_context::PanelRequestContext>,
        voice_context: Option<voice_turn::VoiceRequestContext>,
    ) -> JsonRpcResponse {
        let voice_events_live = voice_context
            .as_ref()
            .is_some_and(voice_turn::VoiceRequestContext::is_live);
        let handler = self.handlers.get(&request.method);
        let voice_use_error = |kind, message| {
            voice_context.as_ref().map_or_else(
                || service_unavailable(request.clone(), message),
                |context| voice_turn::voice_error(request.id.clone(), kind, context),
            )
        };
        let voice_work = match self.voice.as_ref() {
            Some(voice) if handler.is_some() && is_voice_work_method(&request.method) => {
                match voice.admit() {
                    Ok(work) => Some(work),
                    Err(_) => {
                        return voice_use_error(
                            aleph_protocol::panel_voice::VoiceErrorKind::NotConfigured,
                            "voice_disabled",
                        );
                    }
                }
            }
            _ => None,
        };
        let dispatch = async {
            match handler {
                Some(RegisteredHandler::Placeholder(handler)) => handler(request.clone()).await,
                Some(RegisteredHandler::Plain(handler))
                    if self.collaboration.is_some() && is_collaboration_method(&request.method) =>
                {
                    let unavailable = || {
                        service_unavailable(
                            request.clone(),
                            "Collaboration source or dependency unavailable",
                        )
                    };
                    let Some(facade) = self
                        .collaboration
                        .as_ref()
                        .and_then(std::sync::Weak::upgrade)
                    else {
                        return unavailable();
                    };
                    match self.bind_operation(&request.method) {
                        Ok(bound) => bound
                            .invoke(&facade, request.clone())
                            .await
                            .unwrap_or_else(|_| unavailable()),
                        Err(_) => facade
                            .disabled_subagent_tree(request, handler)
                            .await
                            .unwrap_or_else(unavailable),
                    }
                }
                Some(RegisteredHandler::ChatSendWithEngine(handler)) => {
                    handler(request.clone()).await
                }
                Some(RegisteredHandler::Plain(handler)) => match panel_context {
                    Some(context) if panel_capabilities::is_context_method(&request.method) => {
                        panel_capabilities::handle_with_context(request.clone(), context).await
                    }
                    _ if plugins::is_management_method(&request.method)
                        || request.method == "commands.list" =>
                    {
                        plugins::with_plugin_access(
                            panel_context,
                            self.plugin_sessions.as_ref(),
                            request
                                .params
                                .as_ref()
                                .and_then(|params| params.get("session_key")),
                            handler(request.clone()),
                        )
                        .await
                    }
                    _ => handler(request.clone()).await,
                },
                Some(RegisteredHandler::Voice(handler)) => {
                    let context = voice_context
                        .clone()
                        .unwrap_or_default()
                        .with_provider_work(voice_work.clone());
                    handler(request.clone(), context).await
                }
                Some(RegisteredHandler::Fallback(code, message)) => {
                    JsonRpcResponse::error(request.id.clone(), *code, *message)
                }
                None => JsonRpcResponse::error(
                    request.id.clone(),
                    METHOD_NOT_FOUND,
                    format!("Method not found: {}", request.method),
                ),
            }
        };
        let response = match &voice_work {
            Some(work) if !matches!(handler, Some(RegisteredHandler::Voice(_))) => tokio::select! {
                biased;
                _ = work.cancellation().cancelled() => {
                    voice_use_error(
                        aleph_protocol::panel_voice::VoiceErrorKind::Cancelled,
                        "voice_cancelled",
                    )
                }
                response = dispatch => response,
            },
            _ => dispatch.await,
        };
        self.project_panel_snapshot(request, response, voice_events_live, panel_context)
    }

    fn memory_nebula_mounted(&self) -> bool {
        use aleph_protocol::memory_graph::{
            GRAPH_NODE_DETAIL_METHOD, GRAPH_QUERY_METHOD, GRAPH_SEARCH_METHOD,
        };

        [
            GRAPH_QUERY_METHOD,
            GRAPH_SEARCH_METHOD,
            GRAPH_NODE_DETAIL_METHOD,
        ]
        .into_iter()
        .all(|method| self.has_method(method))
    }

    fn project_panel_snapshot(
        &self,
        request: &JsonRpcRequest,
        mut response: JsonRpcResponse,
        voice_events_live: bool,
        panel_context: Option<&crate::gateway::panel_project_context::PanelRequestContext>,
    ) -> JsonRpcResponse {
        use aleph_protocol::panel_voice::{
            VOICE_TURN_CANCEL_METHOD, VOICE_TURN_SYNTHESIZE_METHOD, VOICE_TURN_TRANSCRIBE_METHOD,
        };

        if request.method != aleph_protocol::panel::PANEL_UI_CAPABILITY_SNAPSHOT_METHOD
            || response.error.is_some()
        {
            return response;
        }
        if let Some(result) = response.result.as_mut() {
            if self.memory_nebula_mounted() {
                panel_capabilities::project_memory_nebula(
                    result,
                    self.has_method(aleph_protocol::memory_graph::GRAPH_MUTATE_NOTE_METHOD),
                    self.has_method("memory.delete"),
                );
            }
            if crate::gateway::caller_identity::current_caller_role().as_deref() == Some("operator")
                && panel_capabilities::TERMINAL_PANEL_METHODS
                    .iter()
                    .all(|method| {
                        matches!(
                            self.handlers.get(*method),
                            Some(RegisteredHandler::Plain(_))
                        )
                    })
            {
                panel_capabilities::project_terminal(result);
            }
            if ["teams.list", "teams.list_tasks"].iter().all(|method| {
                matches!(
                    self.handlers.get(*method),
                    Some(RegisteredHandler::Plain(_))
                )
            }) {
                panel_capabilities::project_teams(result);
            }
            if ["projects.list", "projects.get"].iter().all(|method| {
                matches!(
                    self.handlers.get(*method),
                    Some(RegisteredHandler::Plain(_))
                )
            }) {
                panel_capabilities::project_projects(result);
            }
            if matches!(
                self.handlers.get("agents.list"),
                Some(RegisteredHandler::Plain(_))
            ) {
                panel_capabilities::project_agents(result);
            }
            if let Some(context) = panel_context {
                panel_capabilities::project_workspace(result, &context.caller, |method| {
                    matches!(self.handlers.get(method), Some(RegisteredHandler::Plain(_)))
                        && (method != "workbench.list"
                            || crate::capability::workbench::acquire().is_ok())
                });
            }
            let voice_available = voice_events_live
                && self
                    .voice
                    .as_ref()
                    .is_some_and(|voice| voice.status().enabled)
                && [
                    VOICE_TURN_TRANSCRIBE_METHOD,
                    VOICE_TURN_SYNTHESIZE_METHOD,
                    VOICE_TURN_CANCEL_METHOD,
                    "chat.send",
                    "chat.abort",
                ]
                .into_iter()
                .all(|method| self.has_method(method));
            if let Some(fields) = result.as_object_mut() {
                if self.has_method("pr.delegation.manage") {
                    fields.insert("pr_delegation_available".into(), serde_json::json!(true));
                }
                fields.insert("voice_available".into(), serde_json::json!(voice_available));
            }
        }
        response
    }

    pub(crate) fn design_review_methods_mounted(&self) -> bool {
        [
            "workbench.list",
            "workbench.get",
            "workbench.create",
            "workbench.apply",
            "canvas.get",
            "canvas.list",
            "canvas.apply",
        ]
        .iter()
        .all(|method| {
            matches!(
                self.handlers.get(*method),
                Some(RegisteredHandler::Plain(_))
            )
        })
    }

    pub(crate) fn selection_methods_mounted(&self) -> bool {
        matches!(
            self.handlers.get("chat.send"),
            Some(RegisteredHandler::ChatSendWithEngine(_))
        ) && ["chat.history", "workbench.list", "workbench.get"]
            .iter()
            .all(|method| {
                matches!(
                    self.handlers.get(*method),
                    Some(RegisteredHandler::Plain(_))
                )
            })
    }

    pub(crate) fn application_queries_mounted(&self) -> bool {
        ["workbench.list", "workbench.application"]
            .iter()
            .all(|method| {
                matches!(
                    self.handlers.get(*method),
                    Some(RegisteredHandler::Plain(_))
                )
            })
    }

    pub(crate) fn research_queries_mounted(&self) -> bool {
        ["research.list", "research.get"].iter().all(|method| {
            matches!(
                self.handlers.get(*method),
                Some(RegisteredHandler::Plain(_))
            )
        })
    }

    /// Check if a method is registered
    #[must_use]
    pub fn has_method(&self, method: &str) -> bool {
        self.handlers.contains_key(method)
    }

    /// Get a list of all registered method names
    #[must_use]
    pub fn methods(&self) -> Vec<String> {
        self.handlers.keys().cloned().collect()
    }

    /// Get the number of registered handlers
    #[must_use]
    pub fn len(&self) -> usize {
        self.handlers.len()
    }

    /// Check if the registry is empty
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.handlers.is_empty()
    }
}

fn is_collaboration_method(method: &str) -> bool {
    crate::tasks::coordination::capability::owns(method)
        || crate::group_chat::capability::owns(method)
        || crate::teams::capability::owns(method)
        || crate::workflow::capability::owns(method)
        || crate::swarm::capability::owns(method)
        || crate::gateway::subagents::registration::owns(method)
}

fn is_voice_work_method(method: &str) -> bool {
    use aleph_protocol::panel_voice::*;

    matches!(
        method,
        "voice.transcribe"
            | "voice.synthesize"
            | "generation_providers.voices"
            | "voice.format"
            | "voice.record_start"
            | "voice.stream.start"
            | "voice.stream.audio"
            | VOICE_STREAM_FINISH_METHOD
            | VOICE_TURN_CAPTURE_METHOD
            | VOICE_TURN_CAPTURE_READY_METHOD
            | VOICE_TURN_CAPTURE_FINISH_METHOD
            | VOICE_TURN_TRANSCRIBE_METHOD
            | VOICE_TURN_SYNTHESIZE_METHOD
    )
}

impl Default for HandlerRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn test_builtin_handlers() {
        let registry = HandlerRegistry::new();

        assert!(registry.has_method("health"));
        assert!(registry.has_method("echo"));
        assert!(registry.has_method("version"));
        assert!(registry.has_method("panel.capabilities.snapshot"));
    }

    #[tokio::test]
    async fn voice_disabled_rejects_existing_surfaces() {
        let mut registry = HandlerRegistry::new();
        let voice = Arc::new(VoiceProviderSupervisor::new(true));
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = calls.clone();
        registry.register("voice.transcribe", move |req| {
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            async move { JsonRpcResponse::success(req.id, json!({"text": "hello"})) }
        });
        registry.install_voice_provider(voice.clone());
        let request = |method| JsonRpcRequest::new(method, None, Some(json!(1)));
        assert!(registry
            .handle(&request("voice.transcribe"))
            .await
            .error
            .is_none());
        voice.set_enabled(false).unwrap();
        let reply = registry.handle(&request("voice.transcribe")).await;
        assert_eq!(reply.error.unwrap().message, "voice_disabled");
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
        let status = registry
            .handle(&request("voice.status"))
            .await
            .result
            .unwrap();
        assert_eq!(status, json!({"enabled": false, "state": "Disabled"}));
        assert!(registry.handle(&request("health")).await.error.is_none());
    }

    #[tokio::test]
    async fn pr_delegation_panel_snapshot_requires_the_mounted_management_method() {
        use aleph_protocol::panel::{
            PanelUiCapabilitySnapshot, PANEL_UI_CAPABILITY_SNAPSHOT_METHOD,
        };
        let mut registry = HandlerRegistry::new();
        registry.register(PANEL_UI_CAPABILITY_SNAPSHOT_METHOD, |req| async move {
            panel_capabilities::snapshot_response(
                req,
                PanelUiCapabilitySnapshot::new(1, Vec::new()),
            )
        });
        let request = JsonRpcRequest::with_id(PANEL_UI_CAPABILITY_SNAPSHOT_METHOD, None, json!(1));
        assert!(!registry.has_method("pr.delegation.manage"));
        assert_ne!(
            registry.handle(&request).await.result.unwrap()["pr_delegation_available"],
            true
        );
        registry.register("pr.delegation.manage", pr_delegation::handle_manage);
        assert_eq!(
            registry.handle(&request).await.result.unwrap()["pr_delegation_available"],
            true
        );
        registry.unregister("pr.delegation.manage");
        assert_ne!(
            registry.handle(&request).await.result.unwrap()["pr_delegation_available"],
            true
        );
    }

    #[tokio::test]
    async fn panel_snapshot_advertises_teams_only_when_both_handlers_are_mounted() {
        use aleph_protocol::panel::{
            PanelUiCapabilitySnapshot, PANEL_BUILTIN_NAMESPACE, PANEL_UI_CAPABILITY_SNAPSHOT_METHOD,
        };

        fn has_teams_tab(result: &serde_json::Value) -> bool {
            let snapshot: PanelUiCapabilitySnapshot =
                serde_json::from_value(result.clone()).unwrap();
            snapshot.declarations.iter().any(|tab| {
                tab.descriptor.key.plugin_id == PANEL_BUILTIN_NAMESPACE
                    && tab.descriptor.key.tab_id == "teams"
            })
        }

        for (has_list, has_list_tasks) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let mut registry = HandlerRegistry::new();
            registry.register(PANEL_UI_CAPABILITY_SNAPSHOT_METHOD, |req| async move {
                panel_capabilities::snapshot_response(
                    req,
                    PanelUiCapabilitySnapshot::new(1, Vec::new()),
                )
            });

            for (method, mounted, fallback_message) in [
                (
                    "teams.list",
                    has_list,
                    "teams.list requires TeamStore — wire in Gateway startup",
                ),
                (
                    "teams.list_tasks",
                    has_list_tasks,
                    "teams.list_tasks requires CoordTaskStore — wire in Gateway startup",
                ),
            ] {
                if mounted {
                    registry.register(method, move |req| async move {
                        JsonRpcResponse::success(req.id, json!({"method": method}))
                    });
                }

                assert!(registry.has_method(method));
                let request = JsonRpcRequest::with_id(method, None, json!(method));
                let response = registry.handle(&request).await;
                assert_eq!(response.id, request.id);
                if mounted {
                    assert!(response.is_success());
                    assert_eq!(response.result, Some(json!({"method": method})));
                } else {
                    assert!(response.result.is_none());
                    let error = response.error.unwrap();
                    assert_eq!(error.code, INTERNAL_ERROR);
                    assert_eq!(error.message, fallback_message);
                }
            }

            let request =
                JsonRpcRequest::with_id(PANEL_UI_CAPABILITY_SNAPSHOT_METHOD, None, json!(1));
            let response = registry.handle(&request).await;
            assert!(response.is_success());
            let result = response.result.unwrap();
            assert_eq!(has_teams_tab(&result), has_list && has_list_tasks);
        }
    }

    #[test]
    fn remove_from_chain_drops_named_entry_and_reports_change() {
        // Deleting a provider that is present in the failover chain must scrub
        // it and signal the caller to persist the change. Regression guard for
        // the panel-delete bug that left `302ai` dangling in the chain.
        let mut chain = vec!["kimi-for-coding".to_string(), "302ai".to_string()];
        assert!(remove_from_chain(&mut chain, "302ai"));
        assert_eq!(chain, vec!["kimi-for-coding".to_string()]);
    }

    #[test]
    fn remove_from_chain_is_noop_when_absent() {
        // A provider that was never in the chain leaves it untouched and reports
        // "unchanged" so the caller skips an unnecessary section write.
        let mut chain = vec!["kimi-for-coding".to_string()];
        assert!(!remove_from_chain(&mut chain, "302ai"));
        assert_eq!(chain, vec!["kimi-for-coding".to_string()]);
    }

    #[test]
    fn remove_from_chain_drops_every_duplicate() {
        let mut chain = vec!["a".to_string(), "x".to_string(), "a".to_string()];
        assert!(remove_from_chain(&mut chain, "a"));
        assert_eq!(chain, vec!["x".to_string()]);
    }

    #[tokio::test]
    async fn test_custom_handler() {
        let mut registry = HandlerRegistry::empty();

        registry.register("custom", |req| async move {
            JsonRpcResponse::success(req.id, json!({"custom": true}))
        });

        let request = JsonRpcRequest::with_id("custom", None, json!(1));
        let response = registry.handle(&request).await;

        assert!(response.is_success());
    }

    #[tokio::test]
    async fn test_method_not_found() {
        let registry = HandlerRegistry::empty();

        let request = JsonRpcRequest::with_id("nonexistent", None, json!(1));
        let response = registry.handle(&request).await;

        assert!(response.is_error());
        assert_eq!(response.error.unwrap().code, METHOD_NOT_FOUND);
    }

    #[tokio::test]
    async fn test_unregister() {
        let mut registry = HandlerRegistry::new();

        assert!(registry.has_method("health"));
        assert!(registry.unregister("health"));
        assert!(!registry.has_method("health"));
    }

    #[test]
    fn test_methods_list() {
        let registry = HandlerRegistry::new();
        let methods = registry.methods();

        assert!(methods.contains(&"health".to_string()));
        assert!(methods.contains(&"echo".to_string()));
        assert!(methods.contains(&"version".to_string()));
    }

    #[test]
    fn test_plugin_handlers_registered() {
        let registry = HandlerRegistry::new();
        assert!(registry.has_method("plugins.list"));
        assert!(registry.has_method("plugins.install"));
        assert!(registry.has_method("plugins.installFromZip"));
        assert!(registry.has_method("plugins.uninstall"));
        assert!(registry.has_method("plugins.enable"));
        assert!(registry.has_method("plugins.disable"));
        assert!(registry.has_method("plugins.callTool"));
        // Retired 2026-09-20: their only bodies were the lazy-load / unload
        // paths the lifecycle primitives replaced, and no client ever called
        // them (census in the commit that removed them).
        assert!(!registry.has_method("plugins.load"));
        assert!(!registry.has_method("plugins.unload"));
    }

    /// The singular `plugin.*` namespace was described as "canonical" while
    /// every client called the plural. The six verbs no client ever called
    /// are gone; the ones with a client (install/uninstall/update/reload,
    /// marketplace.*) stay. A method that is registered but never called is
    /// not compatibility, it is surface.
    #[test]
    fn the_uncalled_singular_plugin_verbs_are_not_registered() {
        let registry = HandlerRegistry::new();
        for orphan in [
            "plugin.list",
            "plugin.installFromZip",
            "plugin.enable",
            "plugin.disable",
            "plugin.config.get",
            "plugin.config.set",
        ] {
            assert!(
                !registry.has_method(orphan),
                "{orphan} is registered again — it had zero clients when it was cut (2026-09-20)"
            );
        }
        for kept in [
            "plugin.install",
            "plugin.uninstall",
            "plugin.update",
            "plugin.reload",
        ] {
            assert!(
                registry.has_method(kept),
                "{kept} has a client and must stay"
            );
        }
    }

    /// `command.execute` was a second face for what `chat.send` already does
    /// with the same `CommandParser`, and no client ever called it. The
    /// ToolCatalog-less base stub and the startup override both go.
    #[test]
    fn command_execute_is_not_registered() {
        let registry = HandlerRegistry::new();
        assert!(!registry.has_method("command.execute"));
        assert!(
            registry.has_method("commands.list"),
            "commands.list is the surviving face"
        );
    }

    #[tokio::test]
    async fn chat_send_dispatch_uses_the_current_registration() {
        let mut registry = HandlerRegistry::empty();
        let request =
            JsonRpcRequest::with_id("chat.send", Some(json!({"message": "hello"})), json!(1));
        registry.register_engine_chat_send(|req| async move {
            JsonRpcResponse::success(req.id, json!("engine"))
        });
        assert_eq!(
            registry.handle(&request).await.result,
            Some(json!("engine"))
        );
        registry.register("chat.send", |req| async move {
            JsonRpcResponse::success(req.id, req.params.unwrap()["message"].clone())
        });
        assert_eq!(registry.handle(&request).await.result, Some(json!("hello")));
    }

    #[test]
    fn application_requires_plain_list_and_application_only() {
        let mut registry = HandlerRegistry::empty();
        let handler = |req: JsonRpcRequest| async move {
            JsonRpcResponse::success(req.id, serde_json::Value::Null)
        };
        for method in ["workbench.application", "workbench.list"] {
            registry.register(method, handler);
        }
        for method in ["workbench.application", "workbench.list"] {
            assert!(registry.application_queries_mounted());
            let Some(RegisteredHandler::Plain(real)) = registry.handlers.remove(method) else {
                panic!("expected plain handler")
            };
            assert!(!registry.application_queries_mounted());
            registry
                .handlers
                .insert(method.into(), RegisteredHandler::Placeholder(real));
            assert!(!registry.application_queries_mounted());
            registry.register(method, handler);
        }
    }

    #[test]
    fn design_review_methods_require_all_plain_handlers() {
        let methods = [
            "workbench.list",
            "workbench.get",
            "workbench.create",
            "workbench.apply",
            "canvas.get",
            "canvas.list",
            "canvas.apply",
        ];
        let handler = |req: JsonRpcRequest| async move {
            JsonRpcResponse::success(req.id, serde_json::Value::Null)
        };
        let mut registry = HandlerRegistry::empty();
        for method in methods {
            registry.register(method, handler);
        }
        for method in methods {
            assert!(registry.design_review_methods_mounted());
            let Some(RegisteredHandler::Plain(real)) = registry.handlers.remove(method) else {
                panic!("expected plain handler")
            };
            assert!(!registry.design_review_methods_mounted());
            registry
                .handlers
                .insert(method.into(), RegisteredHandler::Placeholder(real));
            assert!(!registry.design_review_methods_mounted());
            registry.handlers.insert(
                method.into(),
                RegisteredHandler::Fallback(-1, "unavailable"),
            );
            assert!(!registry.design_review_methods_mounted());
            registry.register(method, handler);
        }
        assert!(registry.design_review_methods_mounted());
    }

    #[test]
    fn selection_methods_require_real_chat_and_catalog_handlers() {
        let handler = |req: JsonRpcRequest| async move {
            JsonRpcResponse::success(req.id, serde_json::Value::Null)
        };
        let mut registry = HandlerRegistry::new();
        assert!(!registry.research_queries_mounted());
        registry.register("research.list", handler);
        assert!(!registry.research_queries_mounted());
        registry.register("research.get", handler);
        assert!(registry.research_queries_mounted());
        assert!(registry.unregister("research.list"));
        assert!(!registry.research_queries_mounted());
        for method in ["workbench.list", "workbench.get", "chat.history"] {
            registry.register(method, handler);
        }
        assert!(!registry.selection_methods_mounted());
        registry.register("chat.send", handler);
        assert!(!registry.selection_methods_mounted());
        registry.register_engine_chat_send(handler);
        assert!(registry.selection_methods_mounted());
        for method in ["workbench.list", "workbench.get", "chat.history"] {
            assert!(registry.unregister(method));
            assert!(!registry.selection_methods_mounted());
            registry.register(method, handler);
            assert!(registry.selection_methods_mounted());
        }
        registry.register("chat.send", handler);
        assert!(!registry.selection_methods_mounted());
        registry.register_engine_chat_send(handler);
        assert!(registry.unregister("chat.send"));
        assert!(!registry.selection_methods_mounted());
        registry.register("chat.send", handler);
        assert!(!registry.selection_methods_mounted());
    }

    #[test]
    fn test_chat_handlers_registered() {
        let registry = HandlerRegistry::new();
        assert!(registry.has_method("chat.send"));
        assert!(registry.has_method("chat.abort"));
        assert!(registry.has_method("chat.history"));
        assert!(registry.has_method("chat.clear"));
    }

    #[test]
    fn test_services_handlers_registered() {
        let registry = HandlerRegistry::new();
        assert!(registry.has_method("services.start"));
        assert!(registry.has_method("services.stop"));
        assert!(registry.has_method("services.list"));
        assert!(registry.has_method("services.status"));
    }

    #[test]
    fn test_skill_system_handlers_registered() {
        let registry = HandlerRegistry::new();
        assert!(registry.has_method("skills.status"));
        assert!(registry.has_method("skills.refresh"));
        assert!(registry.has_method("skills.update"));
        assert!(registry.has_method("skills.install_dep"));
        assert!(registry.has_method("skills.remove"));
        assert!(registry.has_method("bundled.sync"));
    }

    #[test]
    fn test_identity_handlers_not_registered_until_boot() {
        // identity.get/set/clear/list are wired against the live agent
        // identity directory (SharedIdentityCtx) by register_identity_handlers
        // at server boot, not in HandlerRegistry::new(). An unwired registry
        // must report METHOD_NOT_FOUND rather than a misleading placeholder stub.
        let registry = HandlerRegistry::new();
        assert!(!registry.has_method("identity.get"));
        assert!(!registry.has_method("identity.set"));
        assert!(!registry.has_method("identity.clear"));
        assert!(!registry.has_method("identity.list"));
    }

    #[test]
    fn test_workspace_handlers_registered() {
        let registry = HandlerRegistry::new();
        assert!(registry.has_method("workspace.create"));
        assert!(registry.has_method("workspace.list"));
        assert!(registry.has_method("workspace.get"));
        assert!(registry.has_method("workspace.update"));
        assert!(registry.has_method("workspace.archive"));
        assert!(registry.has_method("workspace.unarchive"));
        assert!(registry.has_method("channels.set_agent"));
        assert!(registry.has_method("agents.bindings"));
    }

    /// Every `workspace.` method this registry knows about is admin-gated.
    ///
    /// Derived from `registry.methods()` rather than written out, because a
    /// literal list is the enumeration mistake one level up: it covers the
    /// family as it stood the day it was typed, and a method added later slips
    /// past it by being absent. There are already three hand-copied copies of
    /// this family across `method_admin.rs` and `method_visibility.rs`, and
    /// `workspace.unarchive` had to be added to each of them by hand.
    ///
    /// The gate is by prefix (`ADMIN_PREFIXES` carries `"workspace."`), so this
    /// cannot fail as things stand. What it pins is that carving one of them
    /// out becomes a visible act — deleting an assertion — rather than a silent
    /// gap between a new method and a table nobody remembered to update.
    #[test]
    fn every_registered_workspace_method_is_admin_gated() {
        let registry = HandlerRegistry::new();
        let family: Vec<String> = registry
            .methods()
            .into_iter()
            .filter(|m| m.starts_with("workspace."))
            .collect();
        assert!(
            !family.is_empty(),
            "the workspace family must be registered here — an empty filter \
             would make the loop below vacuous"
        );
        for method in family {
            assert!(
                crate::gateway::method_admin::method_requires_admin(&method),
                "{method} is reachable by a member"
            );
        }
    }

    #[test]
    fn test_wizard_stub_handlers_registered() {
        let registry = HandlerRegistry::new();
        assert!(registry.has_method("wizard.start"));
        assert!(registry.has_method("wizard.next"));
        assert!(registry.has_method("wizard.answer"));
        assert!(registry.has_method("wizard.cancel"));
        assert!(registry.has_method("wizard.status"));
    }
}

#[cfg(test)]
#[path = "voice_turn/tests.rs"]
pub(crate) mod voice_turn_tests;

pub mod thought_translation;
