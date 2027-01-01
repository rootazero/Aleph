//! WebSocket connection lifecycle orchestrator.
//!
//! Splits the original monolithic `handler.rs` (3527 lines) into five
//! per-phase submodules — `upgrade`, `auth`, `dispatch`, `forward`,
//! `cleanup` — plus this orchestrator. Each phase file owns the pure
//! helpers and (where applicable) the per-phase live logic; this file
//! owns the per-connection state ([`ConnectionContext`]) and the single
//! `tokio::select!` loop that interleaves inbound RPC dispatch,
//! outbound event forwarding, reverse-RPC writes, the idle/ping
//! watchdog, and the slow-consumer wedge detector.
//!
//! The split is structural only — every observable behavior (RPC
//! responses, log lines, metrics, side-effect ordering) is byte-for-byte
//! identical to the pre-split handler. The test module in `handler.rs`
//! is kept whole and re-resolves its `super::*` imports via the
//! `connection::*` re-exports declared at the bottom of `handler.rs`.

use crate::sync_primitives::Arc;
use axum::extract::ws::{CloseFrame, Message as WsMessage, WebSocket};
use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, Notify, RwLock};
use tokio::time::{interval_at, Instant as TokioInstant, MissedTickBehavior};
use tracing::{debug, error, info, warn};

use crate::gateway::event_bus::{GatewayEventBus, TopicEvent};
use crate::gateway::event_scope::EventScopeGuard;
use crate::gateway::handlers::events::{
    handle_list as handle_events_list, handle_subscribe, handle_unsubscribe, SubscriptionManager,
};
use crate::gateway::lane::{ChannelClass, LaneManager};
use crate::gateway::middleware::MiddlewareChain;
use crate::gateway::presence::{PresenceEntry, PresenceTracker};
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, AUTH_REQUIRED, PARSE_ERROR};
use crate::gateway::rate_limiter::RateLimiter;
use crate::gateway::state_version::StateVersionTracker;

use super::per_client_buffer::PerClientBuffer;
use super::ConnectionState;
use crate::gateway::security::SecurityStore;
use event_admission::EventVerdict;

/// UI display events are delivered only to the connection that owns the surface.
/// The event bus itself is process-wide, so this check belongs at the transport
/// boundary rather than relying on a Panel-side surface-id check.
#[must_use]
fn ui_display_admits_connection(
    topic: &str,
    event_data: Option<&serde_json::Value>,
    connection_id: &str,
) -> bool {
    if topic != "capabilities.ui.display" {
        return true;
    }
    let host = crate::capability::projection_host::projection_host();
    ui_display_admits_connection_at_host(
        topic,
        event_data,
        connection_id,
        host.map(|host| host.as_ref()),
    )
}

fn ui_display_admits_connection_at_host(
    topic: &str,
    event_data: Option<&serde_json::Value>,
    connection_id: &str,
    host: Option<&crate::capability::projection_host::ProjectionHost>,
) -> bool {
    topic != "capabilities.ui.display"
        || event_data.is_some_and(|data| {
            data.get("connection_id")
                .and_then(serde_json::Value::as_str)
                == Some(connection_id)
                && host.is_some_and(|host| {
                    crate::gateway::capability_ui::display_mount_is_current(
                        data,
                        connection_id,
                        host,
                    )
                })
        })
}

mod acknowledged_effects;
pub mod auth;
pub mod cleanup;
pub mod dispatch;
mod event_admission;
pub mod forward;
#[cfg(any(unix, windows))]
pub(super) mod local_ipc;
pub mod off_loop;
mod reply_writer;
mod rpc;
#[cfg(test)]
mod transcript_fixture;
pub mod upgrade;
pub(super) mod web_v1;

/// The methods both v1 entries (Desktop IPC and Web `/v1/ws`) mount. One
/// list so the two entries cannot drift apart. Mounted calls use the same
/// dispatch and ownership checks as legacy `/ws`, including the guarded
/// questionnaire resolver. Unmounted methods return `METHOD_NOT_FOUND`.
pub(super) const V1_METHODS: &[&str] = &[
    "health",
    "system.info",
    "activity.stats",
    "memory.stats",
    aleph_protocol::capability_settings::LIST_METHOD,
    aleph_protocol::capability_settings::SET_METHOD,
    "memory_config.summary",
    "memory_config.get",
    "memory_config.update",
    "memory.retrieve_with_trace",
    "dreaming.list_insights",
    "memory.list_corrections",
    "memory.reembed",
    "memory.reembed.cancel",
    "memory.reembed.status",
    "memory.listFacts",
    "memory.curated.list",
    "memory.curated.replace",
    "memory.curated.remove",
    "memory.trace",
    "memory.sessions.summary",
    "memory.sessions.preview",
    "memory.sessions.search_summary",
    "memory.search",
    "memory.delete",
    "runtimes.list",
    "runtimes.refresh",
    "runtimes.install",
    "cron.list",
    "cron.runs",
    "cron.toggle",
    "cron.run",
    "cron.delete",
    "cron.create",
    "cron.update",
    "daemon.logs",
    "gateway.metrics.lanes",
    "gateway.metrics.run_concurrency",
    "subagent.tree",
    "pty.list",
    "pty.history",
    "pty.spawn",
    "pty.attach",
    "pty.input",
    "pty.resize",
    "pty.close",
    "sessions.list",
    "sessions.new",
    "agent.resume",
    "agent.rescue",
    "agent.rescue.create",
    "sessions.acknowledge",
    "sessions.set_topic",
    "sessions.delete",
    "agents.list",
    "agents.get",
    "agents.create",
    "agents.update",
    "agents.set_default",
    "agents.delete",
    "behavior_config.get",
    "behavior_config.update",
    "execution_config.get",
    "execution_config.update",
    "providers.model_policy.get",
    "providers.model_policy.update",
    "providers.catalog",
    "providers.list",
    "providers.get",
    "providers.setDefault",
    "providers.create",
    "providers.update",
    "providers.delete",
    "providers.test",
    "providers.modelsRefresh",
    "providers.oauthLogin",
    "providers.oauthLogout",
    "providers.oauthStatus",
    "embedding_providers.list",
    "embedding_providers.runtimeStatus",
    "embedding_providers.setActive",
    "embedding_providers.add",
    "embedding_providers.update",
    "embedding_providers.remove",
    "embedding_providers.test",
    "embedding_providers.presets",
    "users.me",
    "users.list",
    "agents.files.list",
    "agents.files.get",
    "agents.files.set",
    "agents.bindings",
    "agents.teams",
    "skills.status",
    "skills.refresh",
    "skills.update",
    "skills.install",
    "skills.install_dep",
    "skills.remove",
    "exec.grants.list",
    "exec.grant.revoke",
    "teams.list",
    "teams.list_templates",
    "teams.create_from_roster",
    "teams.create_from_template",
    "teams.disband",
    "teams.delete",
    "teams.chat.history",
    "teams.chat.thread",
    "teams.chat.send",
    "workflow.list_runs",
    "workflow.status",
    "workflow.pending",
    "workflow.confirm",
    "workflow.control",
    "swarm.list_runs",
    "swarm.status",
    "swarm.pending",
    "swarm.confirm",
    "swarm.control",
    "teams.chat.cancel",
    "teams.usage",
    "teams.get",
    "teams.rename",
    "teams.list_tasks",
    "teams.create_task",
    "teams.update_task",
    "teams.task.pause",
    "teams.task.resume",
    "teams.task.retry",
    "teams.task.skip",
    "teams.workflow.approve_step",
    "teams.workflow.reject_step",
    "teams.list_task_runs",
    "teams.list_task_comments",
    "teams.add_task_comment",
    "teams.list_task_events",
    "teams.task.get",
    "teams.task.trace",
    "teams.task.journal.get",
    "teams.task.journal.list",
    "goal.list",
    "loop.list",
    "pr.delegation.manage",
    "loop.wakeup.manage",
    "heartbeat.list",
    "heartbeat.get",
    "heartbeat.runs",
    "heartbeat.create",
    "heartbeat.update",
    "heartbeat.toggle",
    "heartbeat.wake",
    "heartbeat.delete",
    "trace.list",
    "trace.get",
    "extensions.catalog",
    "extensions.installed",
    "extensions.disclosure",
    "extensions.install",
    "extensions.toggle",
    "extensions.uninstall",
    // The Panel can view published frames through the existing verified-user
    // issuer. Resource decisions remain outside the chat surface.
    "browser.viewer.resource.list",
    "browser.viewer.grant.issue",
    "browser.viewer.grant.revoke",
    "browser_config.get",
    "browser_config.update",
    "environments.list",
    "cluster.enroll",
    "cluster.deregister",
    "general_config.get",
    "general_config.update",
    "config.reload",
    "generation_config.get",
    "generation_config.update",
    "generation_providers.list",
    "generation_providers.list_presets",
    "generation_providers.get",
    "generation_providers.create",
    "generation_providers.update",
    "generation_providers.delete",
    "generation_providers.setDefault",
    "generation_providers.test",
    "generation_providers.voices",
    "rerank_config.get",
    "rerank_config.update",
    "rerank_config.test",
    "search_config.get",
    "search_config.update",
    "search_config.test",
    "search_config.deleteBackend",
    "fetch_config.get",
    "fetch_config.update",
    "fetch_config.test",
    "mcp_config.list",
    "mcp_config.get",
    "mcp_config.create",
    "mcp_config.update",
    "mcp_config.delete",
    "mcp_config.provider_status",
    "mcp_config.provider_start",
    "mcp_config.provider_stop",
    "channels.list",
    "channels.set_agent",
    "channel.create",
    "channel.start",
    "channel.stop",
    "channel.delete",
    "channel.pairing.list",
    "channel.pairing.approved",
    "channel.pairing.approve",
    "channel.pairing.reject",
    "channel.pairing.revoke",
    "discord.validate_token",
    "discord.list_guilds",
    "discord.list_channels",
    "discord.audit_permissions",
    "acp.list",
    "acp.get",
    "acp.create",
    "acp.update",
    "acp.delete",
    "acp.set_enabled",
    "acp.test",
    "acp.presets_meta",
    "acp.sessions.list",
    "acp.sessions.cancel",
    "acp.sessions.shutdown",
    "plugins.list",
    "plugins.enable",
    "plugins.disable",
    "plugins.uninstall",
    "plugin.update",
    "plugin.marketplace.list",
    "plugin.marketplace.browse",
    "plugin.marketplace.add",
    "plugin.marketplace.update",
    "plugin.marketplace.remove",
    "plugin.install",
    "plugin.marketplace.install",
    "projects.list",
    "projects.get",
    "projects.rename",
    "projects.archive",
    "projects.member.list",
    "projects.member.add",
    "projects.member.remove",
    "projects.bind_workspace",
    "projects.channel.list",
    "projects.channel.bind",
    "projects.channel.unbind",
    "projects.room_session",
    "projects.memory.list",
    "projects.create",
    "projects.workspace.list",
    "projects.workspace.read",
    "worktrees.archive",
    "worktrees.changes",
    "worktrees.create",
    "worktrees.diff",
    "worktrees.get",
    "worktrees.list",
    "worktrees.merge",
    "worktrees.preview.list",
    "worktrees.preview.start",
    "worktrees.preview.stop",
    "worktrees.preview.viewer",
    "worktrees.reconcile",
    "worktrees.refresh",
    "worktrees.rename",
    "worktrees.remove",
    "worktrees.restore",
    "worktrees.reviews",
    "worktrees.sessions.create",
    "worktrees.settings.get",
    "worktrees.settings.set",
    "workspace.list",
    "workspace.get",
    "workspace.create",
    "workspace.update",
    "workspace.archive",
    "workspace.unarchive",
    aleph_protocol::panel::PANEL_UI_CAPABILITY_SNAPSHOT_METHOD,
    aleph_protocol::panel::PANEL_MODULE_CHUNK_METHOD,
    aleph_protocol::memory_graph::GRAPH_QUERY_METHOD,
    aleph_protocol::memory_graph::GRAPH_SEARCH_METHOD,
    aleph_protocol::memory_graph::GRAPH_NODE_DETAIL_METHOD,
    aleph_protocol::memory_graph::GRAPH_MUTATE_NOTE_METHOD,
    "chat.history",
    "commands.list",
    "chat.queue.withdraw",
    "chat.queue.recovery.read",
    "chat.queue.recovery.ack",
    "canvas.list",
    "canvas.get",
    "canvas.asset.put_chunk",
    "canvas.asset.read_chunk",
    "canvas.create",
    "canvas.apply",
    "chat.models.list",
    "security_config.get",
    "security_config.update",
    "gateway.devices.list",
    "gateway.devices.revoke",
    "gateway.token.current",
    "gateway.token.rotate",
    "gateway.ticket.create",
    "agents.tools_schema",
    "config.get_tool_permissions",
    "config.update_tool_permissions",
    "sessions.patch",
    "session.create",
    "thinking.get",
    "thinking.set",
    "sessions.directory",
    "chat.send",
    "chat.switch_agent",
    "chat.abort",
    "workbench.list",
    "workbench.get",
    "workbench.application",
    "workbench.review",
    "workbench.create",
    "workbench.import",
    "workbench.export",
    "workbench.trade",
    "workbench.apply",
    "workbench.receipt",
    "research.list",
    "research.get",
    "research.update",
    "clarification.pending",
    "clarification.resolve",
    "exec.approvals.pending",
    "exec.approval.resolve",
    "exec.native.control",
    "exec.native.delegations.list",
    "exec.native.delegations.create",
    "exec.native.delegations.revoke",
    "telecom.approval.pending",
    "telecom.approval.review",
    "telecom.approval.resolve",
    "artifacts.summary",
    "session.export_html",
    "artifacts.read_text",
    "artifacts.read_image",
    aleph_protocol::artifact::READ_CHUNK_METHOD,
    aleph_protocol::workspace_tray::METHOD,
    aleph_protocol::panel_voice::VOICE_STATUS_METHOD,
    aleph_protocol::panel_voice::VOICE_TURN_TRANSCRIBE_METHOD,
    aleph_protocol::panel_voice::VOICE_TURN_SYNTHESIZE_METHOD,
    aleph_protocol::panel_voice::VOICE_TURN_CANCEL_METHOD,
    aleph_protocol::chat_transcript::CHAT_TRANSCRIPT_DETAILS_METHOD,
    "trace.by_runs",
    "thought.translation.engines",
    "thought.translation.start",
    "thought.translation.cancel",
    "trace.tool_output",
    "context.breakdown",
];

pub(super) fn v1_mounted(method: &str) -> bool {
    V1_METHODS.contains(&method)
}

fn v1_request_mounted(request: &crate::gateway::protocol::JsonRpcRequest) -> bool {
    use serde_json::Value;

    match request.method.as_str() {
        "browser.viewer.grant.issue" => request.params.as_ref().is_some_and(|params| {
            params.get("permissions") == Some(&serde_json::json!(["frames"]))
        }),
        "trace.by_runs" => request.params.as_ref().is_some_and(|params| {
            params.get("thoughts_only").and_then(Value::as_bool) == Some(true)
                && params.get("run_ids").and_then(Value::as_array).is_some_and(
                    |runs| matches!(runs.as_slice(), [Value::String(id)] if !id.is_empty()),
                )
        }),
        "config.get" => request.params.as_ref().is_some_and(|params| {
            matches!(
                params.get("section").and_then(Value::as_str),
                Some("acp" | "channels" | "policies.terminal")
            )
        }),
        "config.patch" => request.params.as_ref().is_some_and(|params| {
            if params.get("channel_id").is_some() {
                return crate::gateway::handlers::config::exact_channel_patch_id(params).is_some();
            }
            let Some(path) = params.get("path").and_then(Value::as_str) else {
                return false;
            };
            let Some(patch) = params.get("patch").and_then(Value::as_object) else {
                return false;
            };
            if path == "acp" {
                return patch.len() == 1 && patch.get("enabled").is_some_and(Value::is_boolean);
            }
            if path == "policies.terminal" {
                return !patch.is_empty()
                    && patch.iter().all(|(key, value)| match key.as_str() {
                        "enabled" => value.is_boolean(),
                        "font_family" => value.is_string(),
                        "font_size_px"
                        | "max_sessions"
                        | "scrollback_lines"
                        | "idle_timeout_seconds" => value.is_u64(),
                        _ => false,
                    });
            }
            path.strip_prefix("channels.")
                .is_some_and(|id| !id.is_empty() && !id.contains('.'))
                && !patch.is_empty()
                && patch
                    .keys()
                    .all(|key| key != "type" && !key.starts_with("has_"))
        }),
        "teams.update_task" => request.params.as_ref().is_some_and(|params| {
            params.as_object().is_some_and(|fields| {
                fields
                    .keys()
                    .all(|key| matches!(key.as_str(), "task_id" | "status" | "idempotency_key"))
                    && params
                        .get("task_id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| !id.is_empty())
                    && matches!(
                        params.get("status").and_then(Value::as_str),
                        Some("in_progress" | "completed" | "failed" | "cancelled")
                    )
            })
        }),
        "teams.workflow.approve_step" | "teams.workflow.reject_step" => {
            request.params.as_ref().is_some_and(|params| {
                params.as_object().is_some_and(|fields| {
                    fields.keys().all(|key| {
                        matches!(
                            key.as_str(),
                            "task_id" | "comment" | "grounding" | "idempotency_key"
                        )
                    }) && params
                        .get("task_id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| !id.is_empty())
                })
            })
        }
        method => v1_mounted(method),
    }
}

#[cfg(test)]
#[test]
fn activity_stats_is_a_v1_operator_query() {
    assert!(v1_mounted("activity.stats"));
    assert!(crate::gateway::method_admin::method_requires_admin(
        "activity.stats"
    ));
    assert_eq!(
        crate::gateway::lane::Lane::for_method("activity.stats"),
        crate::gateway::lane::Lane::Query
    );
}

#[cfg(test)]
#[test]
fn v1_mounts_session_directory_controls() {
    use crate::gateway::protocol::JsonRpcRequest;
    for method in ["sessions.directory", "commands.list"] {
        assert!(v1_request_mounted(&JsonRpcRequest::notification(
            method, None
        )));
    }
}

#[cfg(test)]
#[test]
fn v1_mounts_recovery_methods_on_desktop_and_web() {
    use crate::gateway::protocol::JsonRpcRequest;
    for method in ["agent.resume", "agent.rescue", "agent.rescue.create"] {
        assert!(v1_request_mounted(&JsonRpcRequest::notification(
            method, None
        )));
    }
}

#[cfg(test)]
#[test]
fn v1_mounts_both_operator_trace_replay_methods() {
    use crate::gateway::{
        lane::Lane, method_admin::method_requires_admin, protocol::JsonRpcRequest,
    };

    for method in ["trace.list", "trace.get"] {
        assert!(
            v1_mounted(method),
            "{method} must be mounted on Protocol v1"
        );
        assert!(
            v1_request_mounted(&JsonRpcRequest::notification(method, None)),
            "{method} request must pass the v1 route"
        );
        assert!(
            method_requires_admin(method),
            "{method} stays operator-only"
        );
        assert_eq!(Lane::for_method(method), Lane::Query, "{method}");
    }
}

#[cfg(test)]
#[test]
fn v1_teams_surface_is_exact_and_keeps_generic_tool_invocation_closed() {
    use crate::gateway::protocol::JsonRpcRequest;

    for method in [
        "workflow.list_runs",
        "workflow.status",
        "workflow.pending",
        "workflow.confirm",
        "workflow.control",
        "swarm.list_runs",
        "swarm.status",
        "swarm.pending",
        "swarm.confirm",
        "swarm.control",
        "teams.list_templates",
        "teams.create_from_roster",
        "teams.create_from_template",
        "teams.chat.thread",
        "teams.disband",
        "teams.delete",
        "teams.update_task",
        "teams.task.retry",
        "teams.task.skip",
        "teams.workflow.approve_step",
        "teams.workflow.reject_step",
        "teams.task.trace",
        "teams.task.journal.list",
    ] {
        assert!(v1_mounted(method), "{method}");
    }
    for method in ["tools.invoke", "teams.create", "teams.unsupported"] {
        assert!(
            !v1_request_mounted(&JsonRpcRequest::notification(method, None)),
            "{method}"
        );
    }
}

#[cfg(test)]
#[test]
fn workbench_v1_keeps_admin_workspace_separate() {
    use crate::gateway::{lane::Lane, method_admin::method_requires_admin};
    for (method, lane) in [
        ("workbench.list", Lane::Query),
        ("workbench.get", Lane::Query),
        ("workbench.application", Lane::Query),
        ("workbench.review", Lane::Query),
        ("workbench.receipt", Lane::Query),
        ("workbench.create", Lane::Mutate),
        ("workbench.import", Lane::Mutate),
        ("workbench.export", Lane::Mutate),
        ("workbench.trade", Lane::Mutate),
        ("workbench.apply", Lane::Mutate),
    ] {
        assert!(v1_mounted(method));
        assert!(!method_requires_admin(method));
        assert_eq!(Lane::for_method(method), lane);
    }
    for method in ["workspace.list", "workspace.create", "workspace.get"] {
        assert!(v1_mounted(method));
        assert!(method_requires_admin(method));
    }
    assert!(!v1_mounted("workspace_document"));
    assert!(V1_EVENT_TOPICS.contains(&"workbench.changed"));
}

#[cfg(test)]
#[test]
fn research_v1_mounts_only_the_user_controls_and_invalidation() {
    use crate::gateway::{lane::Lane, protocol::JsonRpcRequest};

    for (method, lane) in [
        ("research.list", Lane::Query),
        ("research.get", Lane::Query),
        ("research.update", Lane::Mutate),
    ] {
        assert!(v1_request_mounted(&JsonRpcRequest::notification(
            method, None
        )));
        assert_eq!(Lane::for_method(method), lane);
    }
    assert!(!v1_mounted("research.create"));
    assert!(!v1_mounted("research_contribute"));
    assert!(V1_EVENT_TOPICS.contains(&"research.changed"));
}

#[cfg(test)]
#[test]
fn v1_chat_queue_controls_use_waiting_only_methods() {
    use crate::gateway::{lane::Lane, protocol::JsonRpcRequest};

    for method in ["chat.queue.withdraw", "chat.queue.recovery.ack"] {
        assert!(v1_request_mounted(&JsonRpcRequest::notification(
            method, None
        )));
        assert_eq!(Lane::for_method(method), Lane::Mutate);
    }
    let read = "chat.queue.recovery.read";
    assert!(v1_request_mounted(&JsonRpcRequest::notification(
        read, None
    )));
    assert_eq!(Lane::for_method(read), Lane::Query);
    assert!(!v1_mounted("chat.queue.cancel_run"));
}

#[cfg(test)]
#[test]
fn v1_long_stream_preserves_the_delta_and_drops_only_the_oversized_snapshot() {
    let mut frame = serde_json::json!({
        "jsonrpc": "2.0", "method": "stream.response_chunk",
        "params": {"run_id":"r", "seq":22, "delta":"字", "content":"字", "full_text":"汉".repeat(22_000)}
    });
    let projected = v1_event_wire(frame.to_string(), true, "viewer").unwrap();
    let parsed = aleph_client::local_ipc::parse_payload(&projected).unwrap();
    frame["params"].as_object_mut().unwrap().remove("full_text");
    assert_eq!(parsed, frame);
    let complete = serde_json::json!({"jsonrpc":"2.0", "method":"stream.run_complete",
        "params":{"run_id":"r", "seq":23, "summary":{"total_tokens":45, "final_response":"汉".repeat(22_000)}}});
    let projected = v1_event_wire(complete.to_string(), true, "viewer").unwrap();
    let parsed = aleph_client::local_ipc::parse_payload(&projected).unwrap();
    assert_eq!(
        parsed["params"]["summary"],
        serde_json::json!({"total_tokens":45})
    );
    let trace = serde_json::json!({"jsonrpc":"2.0", "method":"stream.agent_trace",
        "params":{"run_id":"r", "seq":22, "event":{"kind":"text_emitted","stream":"final","text":"汉".repeat(22_000)}}});
    let projected = v1_event_wire(trace.to_string(), true, "viewer").unwrap();
    let parsed = aleph_client::local_ipc::parse_payload(&projected).unwrap();
    assert_eq!(parsed["params"]["event"]["truncated"], true);
    assert_eq!(parsed["params"]["event"]["text"], "汉".repeat(21_845));
    frame["params"]["full_text"] = serde_json::json!("汉字");
    assert_eq!(
        v1_event_wire(frame.to_string(), true, "viewer").unwrap(),
        frame.to_string()
    );
    frame["params"]["content"] = serde_json::json!("汉".repeat(22_000));
    let projected = v1_event_wire(frame.to_string(), true, "viewer").unwrap();
    assert!(aleph_client::local_ipc::parse_payload(&projected).is_err());
}

#[cfg(test)]
#[test]
fn v1_team_changed_projects_a_directory_invalidation() {
    let wire = serde_json::json!({"topic":"team.changed", "data":{"team_id":"t1"}}).to_string();
    let projected =
        v1_event_wire(wire, true, "fixture-viewer").expect("team invalidation is mounted");
    let frame: serde_json::Value = serde_json::from_str(&projected).unwrap();
    assert_eq!(frame["method"], "event");
    assert_eq!(
        frame["params"],
        serde_json::json!({"topic":"team.changed", "data":{}})
    );
}

#[cfg(test)]
#[test]
fn v1_team_writes_mount_only_panel_lifecycle_updates() {
    use crate::gateway::{lane::Lane, protocol::JsonRpcRequest};
    use serde_json::json;

    let mounted = |method, params| {
        assert!(Lane::for_method(method).needs_idempotency());
        v1_request_mounted(&JsonRpcRequest::notification(method, Some(params)))
    };
    for method in [
        "teams.task.skip",
        "teams.task.retry",
        "teams.workflow.approve_step",
        "teams.workflow.reject_step",
    ] {
        assert!(mounted(method, json!({"task_id": "task-1"})), "{method}");
    }
    assert!(mounted(
        "teams.update_task",
        json!({"task_id": "task-1", "status": "in_progress"})
    ));
    assert!(!mounted(
        "teams.update_task",
        json!({"task_id": "task-1", "status": "completed", "owner": "other"})
    ));
    assert!(!mounted(
        "teams.update_task",
        json!({"task_id": "task-1", "status": "blocked"})
    ));
    assert!(!mounted(
        "teams.workflow.approve_step",
        json!({"task_id": "task-1", "reviewer_kind": "auto"})
    ));
}

#[cfg(test)]
#[test]
fn v1_mounts_the_operator_capability_settings_methods() {
    use crate::gateway::protocol::JsonRpcRequest;
    use aleph_protocol::capability_settings::{LIST_METHOD, SET_METHOD};

    for method in [LIST_METHOD, SET_METHOD] {
        assert!(v1_request_mounted(&JsonRpcRequest::notification(
            method, None
        )));
    }
}

#[cfg(test)]
#[test]
fn v1_config_requests_are_scoped_to_panel_settings() {
    use crate::gateway::protocol::JsonRpcRequest;
    use serde_json::json;

    let mounted =
        |method, params| v1_request_mounted(&JsonRpcRequest::notification(method, params));
    assert!(mounted("config.get", Some(json!({"section": "acp"}))));
    assert!(!mounted("config.get", None));
    assert!(!mounted(
        "config.get",
        Some(json!({"section": "providers"}))
    ));
    assert!(mounted(
        "config.patch",
        Some(json!({"path": "acp", "patch": {"enabled": false}}))
    ));
    assert!(!mounted(
        "config.patch",
        Some(json!({"path": "acp.adapters", "patch": {"enabled": false}}))
    ));
    assert!(!mounted(
        "config.patch",
        Some(json!({"path": "acp", "patch": {"enabled": false, "adapters": {}}}))
    ));
    assert!(!mounted(
        "config.patch",
        Some(json!({"path": "acp", "patch": {"enabled": "false"}}))
    ));
    assert!(mounted("config.get", Some(json!({"section": "channels"}))));
    assert!(mounted(
        "config.get",
        Some(json!({"section": "policies.terminal"}))
    ));
    assert!(!mounted("config.get", Some(json!({"section": "policies"}))));
    assert!(mounted(
        "config.patch",
        Some(json!({"path": "policies.terminal", "patch": {
            "enabled": false, "font_family": "monospace", "font_size_px": 20,
            "max_sessions": 4, "scrollback_lines": 1000, "idle_timeout_seconds": 30
        }}))
    ));
    for params in [
        json!({"path": "policies", "patch": {"terminal": {"enabled": false}}}),
        json!({"path": "policies.terminal", "patch": {}}),
        json!({"path": "policies.terminal", "patch": {"font_size_px": "20"}}),
        json!({"path": "policies.terminal", "patch": {"provider_revision": "fixture"}}),
    ] {
        assert!(!mounted("config.patch", Some(params)));
    }
    assert!(mounted(
        "config.patch",
        Some(json!({"path": "channels.fixture", "patch": {"enabled": false}}))
    ));
    for path in ["channels", "channels.", "channels.fixture.child", "gateway"] {
        assert!(!mounted(
            "config.patch",
            Some(json!({"path": path, "patch": {"enabled": false}}))
        ));
    }
    assert!(!mounted(
        "config.patch",
        Some(json!({"path": "channels.fixture", "patch": {"type": "telegram"}}))
    ));
    assert!(mounted(
        "config.patch",
        Some(json!({
            "path": "channels", "channel_id": "team.alpha",
            "patch": {"allowed_channels": ["9007199254740993"]}
        }))
    ));
    for params in [
        json!({"path": "channels", "channel_id": "", "patch": {"token": "x"}}),
        json!({"path": "channels", "channel_id": false, "patch": {"token": "x"}}),
        json!({"path": "acp", "channel_id": "team.alpha", "patch": {"enabled": false}}),
        json!({"path": "channels.team", "channel_id": "team.alpha", "patch": {"token": "x"}}),
        json!({"path": "channels", "channel_id": "team.alpha", "patch": {"type": "discord"}}),
        json!({"path": "channels", "channel_id": "team.alpha", "patch": {"has_bot_token": false}}),
        json!({"path": "channels", "channel_id": "team.alpha", "patch": {"enabled": false}}),
    ] {
        assert!(!mounted("config.patch", Some(params)));
    }
}

#[cfg(test)]
#[test]
fn v1_acp_settings_mount_admin_read_and_idempotent_write() {
    use crate::gateway::lane::Lane;
    use crate::gateway::method_admin::method_requires_admin;
    use crate::gateway::protocol::JsonRpcRequest;
    use aleph_protocol::capability_settings::{LIST_METHOD, SET_METHOD};
    use serde_json::json;

    for method in ["acp.presets_meta", LIST_METHOD] {
        let request = JsonRpcRequest::with_id(method, None, json!(1));
        assert!(v1_request_mounted(&request), "{method}");
        assert!(method_requires_admin(method), "{method}");
        assert_eq!(Lane::for_method(method), Lane::Query, "{method}");
    }
    for method in ["acp.set_enabled", SET_METHOD] {
        let request = JsonRpcRequest::with_id(method, None, json!(2));
        assert!(v1_request_mounted(&request), "{method}");
        assert!(method_requires_admin(method), "{method}");
        assert!(Lane::for_method(method).needs_idempotency(), "{method}");
    }
}

#[cfg(test)]
#[test]
fn v1_trace_reads_are_limited_to_one_settled_thought_run() {
    use crate::gateway::protocol::JsonRpcRequest;
    use serde_json::json;

    let mounted =
        |params| v1_request_mounted(&JsonRpcRequest::notification("trace.by_runs", params));
    assert!(mounted(Some(
        json!({"session_key": "last", "run_ids": ["run-1"], "thoughts_only": true})
    )));
    assert!(!mounted(Some(json!({"run_ids": ["run-1"]}))));
    assert!(!mounted(Some(
        json!({"run_ids": ["run-1"], "thoughts_only": false})
    )));
    assert!(!mounted(Some(
        json!({"run_ids": ["run-1", "run-2"], "thoughts_only": true})
    )));
    assert!(!mounted(Some(
        json!({"run_ids": [""], "thoughts_only": true})
    )));
}

#[test]
fn application_hello_requires_mount_and_client_dependencies() {
    use aleph_protocol::system_hello::{negotiate_features, Feature::*};
    let requested = [
        WorkspaceAppsV1,
        WorkspaceV1,
        WorkspaceCatalogV1,
        WorkspaceCatalogV2,
        LiveEvents,
    ];
    let request = JsonRpcRequest::with_id(
        "connect",
        Some(serde_json::json!({"workspace_hello": {
            "protocol":{"major":1,"minor":0},
            "client":{"name":"test","version":"1","platform":"macos","ui_runtime":"nsh"},
            "features":requested,
        }})),
        serde_json::json!(1),
    );
    let (_, legacy) = remote_workspace_hello(&request, "remote");
    assert!(legacy.contains(&WorkspaceV1));
    assert!(!legacy.contains(&WorkspaceAppsV1));
    for desktop in [false, true] {
        let absent = mounted_v1_features(false, false, false, false, desktop);
        let ready = mounted_v1_features(false, false, false, true, desktop);
        assert_eq!(negotiate_features(&requested, &absent), requested[1..]);
        assert_eq!(negotiate_features(&requested, &ready), requested);
        for missing in 0..requested.len() {
            let mut subset = requested.to_vec();
            subset.remove(missing);
            assert_eq!(
                negotiate_features(&subset, &ready),
                negotiate_features(&subset, &absent)
            );
        }
    }
}

#[test]
fn design_review_handshake_on_both_transports() {
    use aleph_protocol::system_hello::{negotiate_features, Feature::*};
    let requested = [
        WorkspaceDesignReviewV1,
        WorkspaceV1,
        WorkspaceDesignV1,
        WorkspaceCatalogV1,
        WorkspaceCatalogV2,
        LiveEvents,
    ];
    let params = serde_json::json!({"workspace_hello": {
        "protocol":{"major":1,"minor":0},
        "client":{"name":"test","version":"1","platform":"macos","ui_runtime":"nsh"},
        "features":requested,
    }});
    let remote = JsonRpcRequest::with_id("connect", Some(params), serde_json::json!(1));
    let (_, granted) = remote_workspace_hello(&remote, "remote");
    assert!(granted.contains(&WorkspaceDesignV1));
    assert!(!granted.contains(&WorkspaceDesignReviewV1));
    for desktop in [false, true] {
        for selection in [false, true] {
            let current = mounted_v1_features(selection, false, false, false, desktop);
            assert!(!current.contains(&WorkspaceDesignReviewV1));
            let ready = mounted_v1_features(selection, false, true, false, desktop);
            let mut offered = requested.to_vec();
            offered.push(Unknown("workspace_design_review_v2".into()));
            let (_, granted) = crate::gateway::handlers::system_hello::negotiate(
                JsonRpcRequest::with_id(
                    "system.hello",
                    Some(serde_json::json!({
                        "protocol":{"major":1,"minor":0},
                        "client":{"name":"test","version":"1","platform":"macos","ui_runtime":"nsh"},
                        "features":offered,
                    })),
                    serde_json::json!(1),
                ),
                "test".into(),
                aleph_protocol::system_hello::HelloLimits {
                    max_message_bytes: 1024,
                    max_inflight_requests: 1,
                },
                None,
                &ready,
                false,
            );
            assert_eq!(granted, requested);
            assert_eq!(negotiate_features(&requested[1..], &ready), requested[1..]);
        }
    }
}

#[test]
fn research_selection_hello_fits_wire_budget_on_both_transports() {
    use aleph_protocol::system_hello::{Feature::*, HelloLimits};
    use serde_json::json;
    for desktop in [false, true] {
        let mut offered = V1_FEATURES.to_vec();
        offered.extend([
            WorkspaceSelectionV2,
            WorkspaceSelectionV3,
            WorkspaceSelectionV4,
            WorkspaceDesignReviewV1,
            WorkspaceAppsV1,
            DesktopLongHistory,
        ]);
        let (normal, inflight) = if desktop {
            (aleph_protocol::framing::DEFAULT_MAX_PAYLOAD_BYTES, 8)
        } else {
            (aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES, 1)
        };
        for budget in [1024, normal as usize] {
            let request = JsonRpcRequest::with_id(
                "system.hello",
                Some(json!({
                    "protocol":{"major":1,"minor":0},
                    "client":{"name":"aleph-panel","version":"1","platform":"macos","ui_runtime":"nsh"},
                    "features":offered,
                })),
                json!("a".repeat(36)),
            );
            assert!(serde_json::to_vec(&request).unwrap().len() <= budget);
            let (reply, granted) = crate::gateway::handlers::system_hello::negotiate(
                request,
                format!("ipc-{}", "a".repeat(36)),
                HelloLimits {
                    max_message_bytes: budget as u64,
                    max_inflight_requests: inflight,
                },
                Some("b".repeat(32)),
                &mounted_v1_features(true, true, true, true, desktop),
                true,
            );
            let bytes = serde_json::to_vec(&reply).unwrap();
            assert!(bytes.len() <= budget, "{} bytes", bytes.len());
            assert_eq!(reply.result.unwrap()["features"], json!(granted));
            assert!(granted.contains(&WorkspaceSelectionV4));
            assert!(granted.contains(&WorkspaceSelectionV3));
            assert!(granted.contains(&WorkspaceDesignReviewV1));
            assert!(granted.contains(&WorkspaceAppsV1));
            assert_eq!(granted.contains(&DesktopLongHistory), desktop);
        }
    }
}

#[test]
fn selection_hello_requires_live_methods_on_both_transports() {
    use aleph_protocol::system_hello::{Feature::*, HelloLimits};
    for (mounted, research) in [(false, false), (false, true), (true, false), (true, true)] {
        for desktop in [false, true] {
            for requested in [false, true] {
                let mut features = vec![
                    WorkspaceV1,
                    WorkspaceCatalogV1,
                    WorkspaceCatalogV2,
                    LiveEvents,
                    ChatTranscript,
                    DesktopLongHistory,
                    WorkspaceDocumentV1,
                ];
                if requested {
                    features.extend([
                        WorkspaceSelectionV2,
                        WorkspaceSelectionV3,
                        WorkspaceSelectionV4,
                    ]);
                }
                let params = serde_json::json!({
                    "protocol":{"major":1,"minor":0},
                    "client":{"name":"test","version":"1","platform":"macos","ui_runtime":"nsh"},
                    "features":features,
                });
                let (reply, granted) = crate::gateway::handlers::system_hello::negotiate(
                    JsonRpcRequest::with_id("system.hello", Some(params), serde_json::json!(1)),
                    "test".into(),
                    HelloLimits {
                        max_message_bytes: 1024,
                        max_inflight_requests: 1,
                    },
                    None,
                    &mounted_v1_features(mounted, research, false, false, desktop),
                    false,
                );
                assert_eq!(
                    reply.result.unwrap()["features"],
                    serde_json::json!(granted)
                );
                assert_eq!(
                    granted.contains(&WorkspaceSelectionV2),
                    mounted && requested
                );
                assert_eq!(
                    granted.contains(&WorkspaceSelectionV3),
                    mounted && requested
                );
                assert_eq!(
                    granted.contains(&WorkspaceSelectionV4),
                    mounted && research && requested
                );
                assert_eq!(granted.contains(&DesktopLongHistory), desktop);
                assert!(granted.contains(&WorkspaceCatalogV2));
            }
        }
    }
}

#[test]
fn workbench_catalog_v2_requires_both_base_features_on_each_transport() {
    use aleph_protocol::system_hello::{Feature::*, HelloLimits};
    for workspace in [false, true] {
        for v1 in [false, true] {
            for v2 in [false, true] {
                let mut features = Vec::new();
                if workspace {
                    features.push(WorkspaceV1);
                }
                if v1 {
                    features.push(WorkspaceCatalogV1);
                }
                if v2 {
                    features.push(WorkspaceCatalogV2);
                }
                let hello = serde_json::json!({"protocol":{"major":1,"minor":0}, "client":{"name":"test","version":"1","platform":"macos","ui_runtime":"nsh"}, "features":features});
                let request = |params| {
                    JsonRpcRequest::with_id("system.hello", Some(params), serde_json::json!(1))
                };
                let (_, local) = crate::gateway::handlers::system_hello::negotiate(
                    request(hello.clone()),
                    "test".into(),
                    HelloLimits {
                        max_message_bytes: 1024,
                        max_inflight_requests: 1,
                    },
                    None,
                    V1_FEATURES,
                    false,
                );
                let (_, remote) = remote_workspace_hello(
                    &request(serde_json::json!({"workspace_hello":hello})),
                    "test",
                );
                for granted in [local, remote] {
                    assert_eq!(granted.contains(&WorkspaceCatalogV2), workspace && v1 && v2);
                }
            }
        }
    }
}

/// A nested hello leaves the legacy connect response and credential exchange intact.
fn remote_workspace_hello(
    request: &JsonRpcRequest,
    conn_id: &str,
) -> (
    Option<serde_json::Value>,
    Vec<aleph_protocol::system_hello::Feature>,
) {
    use aleph_protocol::system_hello::{Feature, HelloLimits};
    let Some(hello) = request
        .params
        .as_ref()
        .and_then(|p| p.get("workspace_hello"))
    else {
        return Default::default();
    };
    let (reply, granted) = crate::gateway::handlers::system_hello::negotiate(
        JsonRpcRequest::with_id("system.hello", Some(hello.clone()), serde_json::json!(0)),
        conn_id.to_owned(),
        HelloLimits {
            max_message_bytes: 8_388_608,
            max_inflight_requests: 128,
        },
        None,
        &[
            Feature::WorkspaceV1,
            Feature::WorkspaceSheetV1,
            Feature::WorkspaceDesignV1,
            Feature::WorkspaceDocumentV1,
            Feature::WorkspaceCatalogV1,
            Feature::WorkspaceCatalogV2,
            Feature::WorkspaceTradeV1,
            Feature::WorkspaceTradeTimeV1,
        ],
        false,
    );
    if granted.contains(&Feature::WorkspaceV1) {
        (reply.result, granted)
    } else {
        Default::default()
    }
}

/// The optional `system.hello` features both v1 entries implement. Granted
/// only when the client also requests them; see
/// [`event_admission::V1EventFeed`] for what `live_events` delivers.
pub(super) const V1_FEATURES: &[aleph_protocol::system_hello::Feature] = &[
    aleph_protocol::system_hello::Feature::LiveEvents,
    aleph_protocol::system_hello::Feature::ChatTranscript,
    aleph_protocol::system_hello::Feature::WorkspaceTray,
    aleph_protocol::system_hello::Feature::WorkspaceV1,
    aleph_protocol::system_hello::Feature::WorkspaceSheetV1,
    aleph_protocol::system_hello::Feature::WorkspaceDesignV1,
    aleph_protocol::system_hello::Feature::WorkspaceDocumentV1,
    aleph_protocol::system_hello::Feature::WorkspaceCatalogV1,
    aleph_protocol::system_hello::Feature::WorkspaceCatalogV2,
    aleph_protocol::system_hello::Feature::WorkspaceTradeV1,
    aleph_protocol::system_hello::Feature::WorkspaceTradeTimeV1,
];

fn mounted_v1_features(
    selection_methods_mounted: bool,
    research_queries_mounted: bool,
    design_review_methods_mounted: bool,
    application_queries_mounted: bool,
    desktop: bool,
) -> Vec<aleph_protocol::system_hello::Feature> {
    use aleph_protocol::system_hello::Feature;
    let mut features = V1_FEATURES.to_vec();
    if selection_methods_mounted {
        features.extend([Feature::WorkspaceSelectionV2, Feature::WorkspaceSelectionV3]);
        if research_queries_mounted {
            features.push(Feature::WorkspaceSelectionV4);
        }
    }
    if design_review_methods_mounted {
        features.push(Feature::WorkspaceDesignReviewV1);
    }
    if application_queries_mounted {
        features.push(Feature::WorkspaceAppsV1);
    }
    if desktop {
        features.push(Feature::DesktopLongHistory);
    }
    features
}

/// The event topics a v1 connection may receive once it negotiated
/// `live_events`. This list only NARROWS: a frame must first pass the shared
/// [`event_admission::admit_event`] decision (identity, scope, ownership,
/// projection) and then name a permitted topic. Team task notifications
/// invalidate the scoped board and never serve as observation records.
/// Only [`event_admission::V1EventFeed`] can produce the tool presentation
/// topic after negotiation. Its raw source topics remain excluded.
pub(super) const V1_EVENT_TOPICS: &[&str] = &[
    aleph_protocol::plan::PLAN_CHANGED_TOPIC,
    crate::gateway::event_emitter::workbench::TOPIC,
    crate::gateway::event_emitter::research::TOPIC,
    aleph_protocol::thought::THOUGHT_TRANSLATION_TOPIC,
    "stream.run_accepted",
    "stream.run_queued",
    "stream.response_chunk",
    "stream.context_gauge",
    "stream.session_updated",
    "stream.running_set_changed",
    "stream.session_receipt_changed",
    "sessions.directory.changed",
    "worktrees.changed",
    "stream.run_complete",
    "stream.run_error",
    // The only frame a send's id ever gets when the message was folded into
    // a run already live on its session; without it Chat waits on that id
    // forever.
    "stream.run_joined",
    "stream.ask_user",
    "stream.clarification_ended",
    "exec.native.changed",
    "approval.requested",
    "approval.resolved",
    "approval.expired",
    aleph_protocol::artifact::TOPIC,
    crate::gateway::event_bus::RUNTIME_INSTALL_PROGRESS_TOPIC,
    crate::capability::group::TOPIC,
    "presence.joined",
    "presence.left",
    "cron.job.changed",
    "heartbeat.task.changed",
    "projects.changed",
    "loop.wakeup.changed",
    "pr.delegation.changed",
    aleph_protocol::subagent_tree::TOPIC,
    aleph_protocol::chat_transcript::CHAT_TOOL_TOPIC,
    aleph_protocol::workbench::answer::CHAT_ANSWER_TOPIC,
    aleph_protocol::pty::PTY_SCREEN_TOPIC,
    aleph_protocol::pty::PTY_EXIT_TOPIC,
    aleph_protocol::canvas::TOPIC,
    aleph_protocol::panel_voice::VOICE_CAPABILITIES_CHANGED_TOPIC,
    "acp.sessions.changed",
    "workspace.changed",
    "node.connected",
    "node.disconnected",
    "memory.reembed.progress",
    "memory.reembed.completed",
    "connection.warning",
];

#[cfg(test)]
#[test]
fn worktree_v1_methods_match_both_transports() {
    let mut registry = crate::gateway::handlers::HandlerRegistry::empty();
    crate::gateway::handlers::worktrees::register(&mut registry);
    let mut expected = registry.methods();
    expected.sort();
    let mut advertised: Vec<_> = V1_METHODS
        .iter()
        .copied()
        .filter(|method| method.starts_with("worktrees."))
        .collect();
    advertised.sort();
    assert_eq!(advertised, expected);
    // A method removed from both transports must still fail the v1 contract.
    for required in [
        "worktrees.archive",
        "worktrees.changes",
        "worktrees.create",
        "worktrees.diff",
        "worktrees.get",
        "worktrees.list",
        "worktrees.merge",
        "worktrees.preview.list",
        "worktrees.preview.start",
        "worktrees.preview.stop",
        "worktrees.preview.viewer",
        "worktrees.reconcile",
        "worktrees.refresh",
        "worktrees.rename",
        "worktrees.remove",
        "worktrees.restore",
        "worktrees.reviews",
        "worktrees.sessions.create",
        "worktrees.settings.get",
        "worktrees.settings.set",
    ] {
        assert!(advertised.contains(&required), "missing {required}");
    }
    assert!(V1_EVENT_TOPICS.contains(&aleph_protocol::worktrees::WORKTREES_CHANGED));
    for topic in [
        "stream.run_accepted",
        "stream.run_queued",
        "stream.run_joined",
    ] {
        assert!(V1_EVENT_TOPICS.contains(&topic), "missing {topic}");
    }
}

fn visibility_payload<'a>(
    frame: &'a serde_json::Value,
    data: Option<&'a serde_json::Value>,
) -> Option<&'a serde_json::Value> {
    // Bare stream notifications put run_id and session_key directly in params.
    data.or_else(|| frame.get("params"))
}

/// Whether an already-admitted wire frame (the exact bytes [`admit_event`]
/// returned) names a v1 topic. Reads the topic from the frame as sent, with
/// the same [`extract_topic_and_data`] every admission term uses, so a
/// wrapped `event` notification and a bare `stream.*` notification are both
/// judged by their real topic. An unparsable frame is refused: v1 sends
/// nothing it cannot name.
///
/// [`admit_event`]: event_admission::admit_event
#[cfg(test)]
pub(super) fn v1_event_admitted(wire: &str, has_session_store: bool) -> bool {
    serde_json::from_str::<serde_json::Value>(wire)
        .ok()
        .is_some_and(|frame| v1_frame_admitted(&frame, has_session_store))
}

fn v1_frame_admitted(frame: &serde_json::Value, has_session_store: bool) -> bool {
    let (topic, data) = extract_topic_and_data(frame);
    if topic == aleph_protocol::workbench::answer::CHAT_ANSWER_TOPIC {
        return has_session_store
            && frame["method"] == topic
            && frame["params"]["type"] == "chat_answer";
    }
    if topic == "tools.changed" {
        return data
            .and_then(|payload| payload.get("scope"))
            .and_then(serde_json::Value::as_str)
            == Some("skills");
    }
    if matches!(topic, "stream.agent_trace" | "stream.model_resolved") {
        return has_session_store
            && matches!(
                crate::gateway::event_visibility::session_identity_of(
                    topic,
                    visibility_payload(frame, data),
                ),
                crate::gateway::event_visibility::SessionIdentity::ByRunId(id)
                    if !id.is_empty()
            );
    }
    V1_EVENT_TOPICS.contains(&topic)
        || aleph_protocol::team_topic::parse_team_topic(topic).is_some_and(|(team_id, kind)| {
            use aleph_protocol::team_topic::TeamTopicKind;
            match kind {
                TeamTopicKind::Message | TeamTopicKind::System | TeamTopicKind::Fanout => true,
                TeamTopicKind::Task => matches!(
                    &topic["team.".len() + team_id.len() + ".task.".len()..],
                    "created"
                        | "updated"
                        | "completed"
                        | "failed"
                        | "cancelled"
                        | "waiting_review"
                        | "skipped"
                        | "paused"
                ),
                TeamTopicKind::Activity => false,
            }
        })
}

fn v1_event_wire(wire: String, has_session_store: bool, conn_id: &str) -> Option<String> {
    let frame = serde_json::from_str::<serde_json::Value>(&wire).ok()?;
    let (topic, payload) = extract_topic_and_data(&frame);
    if topic == "team.changed" {
        // Each client re-reads its authorized team directory.
        let params = serde_json::json!({"topic": topic, "data": {}});
        return serde_json::to_string(&JsonRpcRequest::notification(
            aleph_protocol::jsonrpc::TOPIC_EVENT_METHOD,
            Some(params),
        ))
        .ok();
    }
    if !v1_frame_admitted(&frame, has_session_store) {
        return None;
    }
    // V1 folds response deltas and reads the settled body from chat.history.
    // Oversized copies would turn every later delta and completion into a warning.
    let copy = match topic {
        "stream.response_chunk"
            if frame
                .pointer("/params/content")
                .is_some_and(|v| v.is_string()) =>
        {
            Some(("/params", "full_text"))
        }
        "stream.agent_trace"
            if frame.pointer("/params/event/kind").and_then(|v| v.as_str())
                == Some("text_emitted")
                && frame
                    .pointer("/params/event/stream")
                    .and_then(|v| v.as_str())
                    == Some("final") =>
        {
            Some(("/params/event", "text"))
        }
        "stream.run_complete" => Some(("/params/summary", "final_response")),
        _ => None,
    };
    if let Some((path, field)) = copy {
        if frame.get("method").and_then(|m| m.as_str()) == Some(topic)
            && frame
                .pointer(path)
                .and_then(|v| v.get(field))
                .and_then(|v| v.as_str())
                .is_some_and(|s| s.len() > aleph_client::local_ipc::MAX_STRING_BYTES)
        {
            let trace = topic == "stream.agent_trace";
            let mut projected = frame;
            let object = projected.pointer_mut(path)?.as_object_mut()?;
            // TextEmitted requires a string. Preserve the sequence and identify the
            // preview explicitly. The complete authoritative record stays in Core.
            if trace {
                let text = object.get(field)?.as_str()?;
                let end = text.floor_char_boundary(aleph_client::local_ipc::MAX_STRING_BYTES);
                object.insert(
                    field.into(),
                    serde_json::Value::String(text[..end].to_owned()),
                );
                object.insert("truncated".into(), serde_json::Value::Bool(true));
            } else {
                object.remove(field);
            }
            return serde_json::to_string(&projected).ok();
        }
    }
    if !matches!(topic, "presence.joined" | "presence.left") {
        return Some(wire);
    }
    // Presence producers include connection IDs for legacy subscribers.
    if payload
        .and_then(|data| data.get("conn_id"))
        .and_then(serde_json::Value::as_str)
        == Some(conn_id)
    {
        return None;
    }
    let mut data = serde_json::json!({});
    if let Some(timestamp) = frame.pointer("/params/timestamp") {
        data["timestamp"] = timestamp.clone();
    }
    let params = serde_json::json!({"topic": topic, "data": data});
    serde_json::to_string(&JsonRpcRequest::notification(
        aleph_protocol::jsonrpc::TOPIC_EVENT_METHOD,
        Some(params),
    ))
    .ok()
}

// Bring every helper used by the orchestrator into this module's scope.
// (The test module in `handler.rs` reaches them via the re-exports
// declared at the bottom of this file.)
pub use auth::{
    connect_auth_without_device_manager, connect_verdict, credential_provenance_device_id,
    derive_verified_user, finalize_handshake_identity, has_presented_device_credential,
    node_connect_claim, resolve_stamped_identity, revalidate_connect_credential_source,
    wall_admits, NodeConnectClaim,
};
pub use dispatch::{
    dispatch_for_connection, dispatch_with_caller_context, idempotency_principal,
    is_browser_viewer_method, process_request, revalidate_for_dispatch, viewer_denied_response,
    viewer_principal, CallerSnapshot,
};
pub use forward::{
    device_revoked_id, device_revoked_should_close, event_wire_form, extract_topic_and_data,
    forward_bus_to_client, is_token_rotated_frame, overflow_warning_frame,
    rotated_should_close_remote, DEVICE_REVOKED_TOPIC, TOKEN_ROTATED_TOPIC,
};
pub(crate) use upgrade::ws_upgrade_handler;
pub use upgrade::{parse_trusted_ips, refuse_insecure_remote};

// `cleanup::run_cleanup` is invoked by name only, no import needed.

/// Classify an inbound JSON-RPC frame by SHAPE and parse it as a response.
///
/// A frame is a **response** iff it
///
/// 1. carries an `id` that is not `null`,
/// 2. carries NO `method` key, and
/// 3. carries a `result` OR an `error` KEY.
///
/// Key *presence* — not the parsed value — is what decides. `JsonRpcResponse`
/// stores `result` as an `Option<Value>`, and serde maps a JSON `null` to
/// `None`, so a peer that answered `{"jsonrpc":"2.0","id":"rpc-0",
/// "result":null}` was NOT response-shaped under a value-presence test: the
/// frame fell through to the request path, failed on the missing `method`,
/// and the pending call waited out its full timeout even though the peer had
/// answered.
///
/// `None` means "not a response": requests and notifications (no `id`, or a
/// `method` key) and malformed frames keep their existing handling — the
/// caller falls through to the request path, whose parse-error reply is
/// unchanged.
///
/// Shared by the center's connection demux and the node's frame handler
/// (`aleph-server node`) so the two ends of one wire cannot classify the
/// same frame differently.
#[must_use]
pub fn parse_response_frame(text: &str) -> Option<JsonRpcResponse> {
    let frame: serde_json::Value = serde_json::from_str(text).ok()?;
    let object = frame.as_object()?;
    let has_id = object.get("id").is_some_and(|id| !id.is_null());
    let has_method = object.contains_key("method");
    let has_payload = object.contains_key("result") || object.contains_key("error");
    if !has_id || has_method || !has_payload {
        return None;
    }
    serde_json::from_str::<JsonRpcResponse>(text).ok()
}

/// Shared context for handling a WebSocket connection.
pub struct ConnectionContext {
    middleware_chain: MiddlewareChain,
    event_bus: Arc<GatewayEventBus>,
    connections: Arc<RwLock<HashMap<String, ConnectionState>>>,
    subscription_manager: Arc<SubscriptionManager>,
    presence: Arc<PresenceTracker>,
    state_versions: Arc<StateVersionTracker>,
    rate_limiter: Arc<RateLimiter>,
    lane_manager: Arc<LaneManager>,
    idempotency_guard: Arc<crate::gateway::idempotency::IdempotencyGuard>,
    event_scope_guard: Arc<EventScopeGuard>,
    /// Channel-class for lane priority. Derived once per connection from
    /// the peer address: loopback peers are classed as
    /// [`ChannelClass::Desktop`] so the local Panel can draw from the
    /// reserved desktop semaphore pool; everyone else is
    /// [`ChannelClass::Bot`].
    ///
    /// Known limitation: today there is no first-class "token issuer"
    /// metadata, so local bot adapters (Telegram/Slack daemons running
    /// on the same host as the gateway) also connect via loopback and
    /// will inherit Desktop priority. This is acknowledged by the
    /// Panel-first goal as an accepted trade-off until token issuance
    /// carries an explicit issuer marker.
    channel_class: ChannelClass,
    /// How often to send a WS-level Ping frame. See `GatewayConfig`.
    ping_interval_secs: u64,
    /// Close the connection if no inbound frame arrives within this many
    /// seconds. See `GatewayConfig`.
    idle_timeout_secs: u64,
    /// When true, every mutating RPC (Execute / Mutate / System lane)
    /// MUST carry an `idempotency_key` or it is rejected before lane
    /// dispatch with [`IDEMPOTENCY_KEY_REQUIRED`](crate::gateway::protocol::IDEMPOTENCY_KEY_REQUIRED).
    require_idempotency_key: bool,
    /// Security store handle. Used by the cluster node connect/disconnect
    /// paths to stamp the enrolled device's `last_seen_at` so the offline
    /// view in `environments.list` stays honest. `None` in probe/legacy
    /// wiring — stamping is then skipped.
    authorization: crate::gateway::security::authorization::GatewayAuthorization,
    security_store: Option<Arc<SecurityStore>>,
    /// Device-token manager for bootstrap-ticket / per-device-token auth.
    device_token_mgr: Option<Arc<crate::gateway::security::DeviceTokenManager>>,
    /// Resolved client IP (the trusted-proxy-forwarded client behind a
    /// reverse proxy, else the raw socket peer). Used for the per-IP
    /// connection cap, the rate-limit identity and audit rows — i.e. for
    /// *bucketing*. Never for authority: that is [`Self::client_is_local`].
    client_ip: IpAddr,
    /// Whether this connection is genuinely local — loopback peer AND not a
    /// trusted-proxy hop. Every loopback *privilege* (zero-config operator at
    /// `connect`, per-IP cap exemption, rate-limit exemption, desktop lane
    /// pool, "do not kick on token rotation") reads THIS, not
    /// `client_ip.is_loopback()`: behind a same-host reverse proxy that emits
    /// no `X-Forwarded-For`, the resolved IP falls back to the proxy's own
    /// loopback address, which would turn "I could not determine the real
    /// client" into full unauthenticated operator. See
    /// [`crate::gateway::trusted_proxy::ResolvedClient::local`].
    client_is_local: bool,
    /// Cluster node registry (shared Arc). The connect handler registers a
    /// `role:node` connection here and cleanup deregisters it.
    node_registry: Arc<crate::cluster::NodeRegistry>,
    /// Shared exec-approval manager for node-initiated approvals (cluster ③).
    /// `None` ⇒ `node.approval.request` is refused.
    exec_approval_manager: Option<Arc<crate::exec::manager::ExecApprovalManager>>,
    /// Security audit log for remote-connection auth forensics. Records
    /// `AuthFailure` on a rejected remote `connect` and `RateLimited` when the
    /// flood guard closes an unauthorized connection. `None` ⇒ auth events are
    /// not persisted (probe/degraded wiring).
    audit_log: Option<crate::security::audit::SecurityAuditLog>,
    /// Session store for the owner-scoped WS event filter (P1 data isolation,
    /// spec §5.4). `None` ⇒ that 4th filter term is skipped (zero-change
    /// guarantee — see `GatewaySharedState::session_store`).
    session_store: Option<Arc<dyn crate::gateway::session_store::SessionStore>>,
    thought_translation:
        Option<Arc<crate::gateway::handlers::thought_translation::TranslationService>>,
    /// Team store for the same filter's `team.<id>.*` plane (team chat bodies,
    /// published as raw `{topic,data}` strings). `None` ⇒ those frames are
    /// denied — see `GatewaySharedState::team_store`.
    team_store: Option<Arc<dyn crate::teams::TeamStore>>,
    /// Process-shared run→session / session→owner cache backing the filter.
    /// See `crate::gateway::event_visibility`.
    event_visibility: Arc<crate::gateway::event_visibility::EventVisibilityIndex>,
}

impl ConnectionContext {
    fn from_shared(
        state: &super::GatewaySharedState,
        channel_class: ChannelClass,
        client_ip: IpAddr,
        client_is_local: bool,
    ) -> Self {
        Self {
            middleware_chain: state.middleware_chain.clone(),
            event_bus: state.event_bus.clone(),
            connections: state.connections.clone(),
            subscription_manager: state.subscription_manager.clone(),
            presence: state.presence.clone(),
            state_versions: state.state_versions.clone(),
            rate_limiter: state.rate_limiter.clone(),
            lane_manager: state.lane_manager.clone(),
            idempotency_guard: state.idempotency_guard.clone(),
            event_scope_guard: state.event_scope_guard.clone(),
            channel_class,
            ping_interval_secs: state.ping_interval_secs,
            idle_timeout_secs: state.idle_timeout_secs,
            require_idempotency_key: state.require_idempotency_key,
            authorization: state.authorization.clone(),
            security_store: state.security_store.clone(),
            device_token_mgr: state.device_token_mgr.clone(),
            client_ip,
            client_is_local,
            node_registry: state.node_registry.clone(),
            exec_approval_manager: state.exec_approval_manager.clone(),
            audit_log: state.audit_log.clone(),
            thought_translation: state.thought_translation.clone(),
            session_store: state.session_store.clone(),
            team_store: state.team_store.clone(),
            event_visibility: state.event_visibility.clone(),
        }
    }
}

pub async fn handle_connection(
    socket: WebSocket,
    peer_addr: SocketAddr,
    ctx: ConnectionContext,
    network_stop: &tokio_util::sync::CancellationToken,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (mut write, mut read) = socket.split();
    let conn_id = format!("{peer_addr}");

    info!("New WebSocket connection: {}", conn_id);

    let (buffer, mut client_event_rx) = PerClientBuffer::new();
    let buffer_metrics = buffer.metrics().clone();

    tokio::spawn(forward_bus_to_client(ctx.event_bus.subscribe(), buffer));

    // Reverse-RPC outbound channel for this connection. Frames pushed here are
    // written verbatim to the socket by the dedicated select arm below (they
    // bypass the EventBus topic/scope filtering, which would drop RPC frames).
    // Registered under conn_id so reverse-RPC callers can reach this specific
    // connection; deregistered on cleanup.
    let (rpc_out_tx, mut rpc_out_rx) = tokio::sync::mpsc::channel::<String>(64);
    // Clone kept for node-initiated request replies (cluster ③): a spawned
    // approval task sends its JSON-RPC response here; the select arm below
    // writes it to the socket.
    let rpc_out_tx_replies = rpc_out_tx.clone();
    // Slow-consumer teardown: a reverse-RPC call whose outbound queue wedges (the
    // peer stopped draining = half-open / slow consumer) fires this so the select
    // loop below exits and runs the normal cleanup — reaping a zombie the inbound
    // idle-watchdog would miss for a write-only wedge. Maps openclaw
    // `rejectSlowNodeSocket`. Non-node connections never have their channel pulled
    // from the NodeRegistry, so their `call()` never runs and this never fires.
    let rpc_close = Arc::new(Notify::new());
    let rpc_channel = crate::cluster::ReverseRpcChannel::with_close(rpc_out_tx, rpc_close.clone());
    let rpc_pending = rpc_channel.pending();
    // The channel reaches the outside world exactly one way: a node-shaped
    // connect (params carrying `commands`/`tags`) stores this clone inside its
    // `NodeSession`, and `node_invoke` / `node_file` / the approval path pull it
    // back out of the `NodeRegistry`. There is no second index.
    let rpc_channel_for_node = rpc_channel;
    // Disabled once the outbound channel closes so the select arm below stops
    // being polled (a closed mpsc receiver is always-ready and would spin).
    let mut rpc_open = true;

    // Initialize connection state
    {
        let mut conns = ctx.connections.write().await;
        conns.insert(
            conn_id.clone(),
            ConnectionState::new(ctx.client_ip, ctx.client_is_local),
        );
    }

    // Transport keep-alive: periodic Ping + inbound idle watchdog.
    // The browser/`tokio-tungstenite` peer auto-Pongs, so any live socket
    // updates `last_activity_at` at least once per `ping_interval`. A dead
    // socket (closed peer that the OS hasn't detected yet, common when a
    // laptop sleeps with the lid closed) silently stops replying — after
    // `idle_timeout` we tear the connection down with WS code 1008 so the
    // panel/notification-bridge can reconnect promptly instead of waiting on
    // OS-level TCP keepalive (default ≥2h on macOS/Linux).
    let ping_period = Duration::from_secs(ctx.ping_interval_secs.max(1));
    let idle_timeout = Duration::from_secs(ctx.idle_timeout_secs.max(ctx.ping_interval_secs));
    let mut ping_timer = interval_at(TokioInstant::now() + ping_period, ping_period);
    ping_timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut last_activity_at = Instant::now();
    // Closes the socket after too many login-wall rejections (stale-token
    // retry loops); see `flood_guard` module docs.
    let mut flood_guard = super::flood_guard::UnauthorizedFloodGuard::new(
        super::flood_guard::MAX_UNAUTHORIZED_STRIKES,
    );
    // The paired device this session authenticated as, latched at the `connect`
    // handshake (`ConnectAuthOutcome::{Authorized,BootstrapExchanged}.device_id`).
    // `None` for loopback, legacy shared-token and still-walled connections —
    // they are not bound to a device record. Read only by the per-device
    // revocation kick below; kept as a connection local rather than in the shared
    // `ConnectionState` because exactly one reader exists (R10 "zero consumers ⇒
    // no abstraction").
    let mut session_device_id: Option<String> = None;
    // In-flight read-only RPCs dispatched outside the select loop (see
    // `off_loop`). After the loop exits, `OffLoopRpcs::shutdown` drops queued
    // work, aborts active tasks and waits at most `OFF_LOOP_SHUTDOWN_GRACE` for
    // them before the connection cleanup runs (see the end of this function).
    let mut off_loop_rpcs = off_loop::OffLoopRpcs::new();
    let rpc_executor = rpc::RpcExecutor {
        middleware: ctx.middleware_chain.clone(),
        lanes: ctx.lane_manager.clone(),
        idempotency: ctx.idempotency_guard.clone(),
        class: ctx.channel_class,
    };
    let paired_store = ctx.security_store.as_ref().filter(|store| {
        ctx.device_token_mgr
            .as_ref()
            .is_some_and(|manager| Arc::ptr_eq(store, manager.store()))
    });
    let mut rpc_peer = dispatch::DispatchPeer::panel(
        ctx.connections.clone(),
        conn_id.clone(),
        ctx.client_is_local,
        paired_store.cloned(),
    );
    let mut _management = rpc_peer.bind_management();
    let mut ui_effects = acknowledged_effects::AcknowledgedEffects::new();
    let ui_dispatch = acknowledged_effects::EffectDispatch {
        middleware: ctx.middleware_chain.clone(),
        connections: ctx.connections.clone(),
        lanes: ctx.lane_manager.clone(),
        idempotency: ctx.idempotency_guard.clone(),
        conn_id: conn_id.clone(),
        class: ctx.channel_class,
        client_is_local: ctx.client_is_local,
    };

    drain_network_traffic(network_stop, async {
        while !network_stop.is_cancelled() {
        tokio::select! {
            _ = network_stop.cancelled() => break,
            // Handle incoming messages
            msg = read.next() => {
                if network_stop.is_cancelled() {
                    break;
                }
                if matches!(msg, Some(Ok(_))) {
                    last_activity_at = Instant::now();
                }
                match msg {
                    Some(Ok(WsMessage::Text(text))) => {
                        debug!("WS recv from {}: {} bytes", conn_id, text.len());

                        // Reverse-RPC response interception: a frame that is a
                        // JSON-RPC *response* (has `id`, no `method`, and a
                        // `result`/`error` key) is the reply to a
                        // server-initiated request. Route it to the pending
                        // table and stop — do NOT treat it as a client request
                        // (it would fail JsonRpcRequest parsing, which
                        // requires `method`).
                        //
                        // The discriminator is the shared
                        // `parse_response_frame`, the same one the node uses
                        // on its side: one rule, one wire.
                        if let Some(maybe_resp) = parse_response_frame(&text) {
                            if let Some(id) = maybe_resp.id.clone() {
                                rpc_pending.resolve(&id, maybe_resp);
                            }
                            continue;
                        }

                        // Node-initiated reverse request (cluster ③): a
                        // `node.approval.request` from a REGISTERED node
                        // connection is driven asynchronously and answered with a
                        // JSON-RPC response on this connection's outbound. Spawned
                        // so the select loop is not blocked for the (up to 120s)
                        // operator decision. Node identity is taken from the
                        // authenticated connection (anti-spoof), never params.
                        if let Ok(node_req) = serde_json::from_str::<JsonRpcRequest>(&text) {
                            if node_req.method == "node.approval.request" {
                                // LAN-trust: every connection is an implicit
                                // operator, so the node-approval path is always
                                // reachable. Node identity is taken from the
                                // connection (anti-spoof), never params.
                                match (
                                    ctx.node_registry.node_identity_by_conn(&conn_id),
                                    ctx.exec_approval_manager.clone(),
                                ) {
                                    (Some((node_id, node_name)), Some(manager)) => {
                                        let event_bus = ctx.event_bus.clone();
                                        let out = rpc_out_tx_replies.clone();
                                        let req_id = node_req.id.clone();
                                        let params = node_req
                                            .params
                                            .clone()
                                            .unwrap_or(serde_json::Value::Null);
                                        let tool = params
                                            .get("tool")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or_default()
                                            .to_string();
                                        let reason = params
                                            .get("reason")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or_default()
                                            .to_string();
                                        // Redacted action summary from the node.
                                        // Absent (older node) ⇒ falls back to the
                                        // tool name in `run_node_approval`.
                                        let action = params
                                            .get("action")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or_default()
                                            .to_string();
                                        tokio::spawn(async move {
                                            let (outcome, deny_reason) =
                                                crate::approval::run_node_approval(
                                                    &manager,
                                                    &event_bus,
                                                    &node_id,
                                                    &node_name,
                                                    &tool,
                                                    &action,
                                                    &reason,
                                                )
                                                .await;
                                            // Optional field: older nodes ignore it,
                                            // newer ones relay the operator's own
                                            // words to their model.
                                            let mut body =
                                                serde_json::json!({ "outcome": outcome });
                                            if let Some(r) = deny_reason {
                                                body["deny_reason"] =
                                                    serde_json::Value::String(r);
                                            }
                                            let resp = JsonRpcResponse::success(
                                                req_id, body,
                                            );
                                            if let Ok(s) = serde_json::to_string(&resp) {
                                                let _ = out.send(s).await;
                                            }
                                        });
                                    }
                                    _ => {
                                        // Not a registered node conn, or no
                                        // manager wired: refuse.
                                        let resp = JsonRpcResponse::error(
                                            node_req.id.clone(),
                                            -32000,
                                            "node.approval.request not permitted".to_string(),
                                        );
                                        if let Ok(s) = serde_json::to_string(&resp) {
                                            let _ = rpc_out_tx_replies.send(s).await;
                                        }
                                    }
                                }
                                continue;
                            }
                        }

                        // Parse request to check method for auth gating
                        let request: Result<JsonRpcRequest, _> = serde_json::from_str(&text);

                        let response = match request {
                            Ok(ref req) => {
                                // Session-init invariant: the first frame on a
                                // connection must be `connect`. LAN-trust drops
                                // all token machinery, but the handshake still
                                // bootstraps per-connection session state (presence,
                                // surface kind, operator permissions).
                                let is_first = {
                                    let conns = ctx.connections.read().await;
                                    conns.get(&conn_id).is_none_or(|s| s.first_message)
                                };
                                if is_first && req.method != "connect" {
                                    warn!(
                                        "Connection {} rejected: first request must be 'connect' (got '{}')",
                                        conn_id, req.method
                                    );
                                    let response = JsonRpcResponse::error(
                                        req.id.clone(),
                                        AUTH_REQUIRED,
                                        "First request must be 'connect'",
                                    );
                                    let response_str = serde_json::to_string(&response).unwrap_or_default();
                                    let _ = write.send(WsMessage::Text(response_str.into())).await;
                                    break;
                                }

                                {
                                    // Dispatch path. LAN-trust treats every
                                    // connection as an implicit operator.

                                    // Use the resolved origin, not the TCP peer behind a proxy or
                                    // an identity from request params. Middleware limits principals separately.
                                    let origin = (!ctx.client_is_local).then_some(ctx.client_ip);
                                    if let Err(response) = rpc::check_origin_rate(&ctx.rate_limiter, origin, req) {
                                        let response = serde_json::to_string(&response).unwrap_or_default();
                                        if let Err(error) = write.send(WsMessage::Text(response.into())).await {
                                            error!(%error, %conn_id, "failed origin rate limit response");
                                            break;
                                        }
                                        continue;
                                    }

                                    // Originating-connection role for the login
                                    // wall. Resolved at the `connect` handshake
                                    // (loopback ⇒ operator; remote ⇒ operator iff
                                    // a valid Gateway token was presented, else
                                    // guest) and stamped onto ConnectionState;
                                    // every later request reads it here. Absent
                                    // state (pre-handshake / probe) defaults by
                                    // network position — loopback operator,
                                    // remote guest (fail closed).
                                    // Role, user and handshake-verified user are read in
                                    // ONE snapshot (single `connections` read) so they
                                    // can never disagree about the same request.
                                    let caller_snapshot = dispatch::CallerSnapshot::read(
                                        &ctx.connections,
                                        &conn_id,
                                        ctx.client_is_local,
                                    )
                                    .await;
                                    let caller_role: Option<String> = caller_snapshot.role.clone();

                                    // The originating user (`caller_snapshot.user`) and its
                                    // handshake-verified counterpart travel inside
                                    // `caller_snapshot`; pre-handshake / probe paths
                                    // default by network position (loopback = implicit
                                    // owner, never verified).

                                    // Login wall (Gateway-token model): an
                                    // unauthorized connection — a remote Panel
                                    // that has not presented a valid Gateway
                                    // token — may only (re)issue `connect` to
                                    // authorize. Every other method is refused
                                    // until a valid credential is presented.
                                    // Loopback, token-authorized and
                                    // member-resolved connections pass freely
                                    // here; the admin/member split is a
                                    // *separate*, deeper gate (`method_admin.rs`
                                    // inside `process_request`). See
                                    // `wall_admits` for the predicate and why it
                                    // is extracted (host-testable).
                                    if !wall_admits(caller_role.as_deref(), &req.method) {
                                        let resp = JsonRpcResponse::error(
                                            req.id.clone(),
                                            AUTH_REQUIRED,
                                            auth::LOGIN_WALL_MESSAGE.to_string(),
                                        );
                                        let resp_str =
                                            serde_json::to_string(&resp).unwrap_or_default();
                                        if let Err(e) =
                                            write.send(WsMessage::Text(resp_str.into())).await
                                        {
                                            error!(
                                                "Failed to send auth-required response to {}: {}",
                                                conn_id, e
                                            );
                                            break;
                                        }
                                        if flood_guard.record_rejection() {
                                            warn!(
                                                "Connection {} closed: {} requests without a \
                                                 valid Gateway token (flood guard)",
                                                conn_id,
                                                flood_guard.strikes()
                                            );
                                            // Forensic trail: one row per abusive
                                            // connection (bounded by the flood-guard
                                            // close, not per rejected frame).
                                            if let Some(log) = ctx.audit_log.as_ref() {
                                                log.log(crate::security::audit::AuditEntry::rate_limited(
                                                    ctx.client_ip.to_string(),
                                                    format!(
                                                        "connection closed: {} unauthorized requests (flood guard)",
                                                        flood_guard.strikes()
                                                    ),
                                                )).await;
                                            }
                                            break;
                                        }
                                        continue;
                                    }

                                    // Browser-viewer methods need a handshake-VERIFIED
                                    // user (member/operator, stamped user == verified).
                                    // Gate BEFORE the idempotency cache so a cached
                                    // payload can never reach an unverified caller.
                                    if dispatch::is_browser_viewer_method(&req.method)
                                        && dispatch::viewer_principal(&caller_snapshot).is_none()
                                    {
                                        dispatch::viewer_denied_response(req.id.clone())
                                    } else if req.method == "events.subscribe" {
                                        let resp = handle_subscribe(req.clone(), &conn_id, ctx.subscription_manager.clone()).await;
                                        serde_json::to_string(&resp).unwrap_or_default()
                                    } else if req.method == "events.unsubscribe" {
                                        let resp = handle_unsubscribe(req.clone(), &conn_id, ctx.subscription_manager.clone()).await;
                                        serde_json::to_string(&resp).unwrap_or_default()
                                    } else if req.method == "events.list" {
                                        let resp = handle_events_list(req.clone(), &conn_id, ctx.subscription_manager.clone()).await;
                                        serde_json::to_string(&resp).unwrap_or_default()
                                    } else {
                                        debug!(method = %req.method, "RPC dispatch");
                                        let plan = match rpc::prepare(req, &caller_snapshot, ctx.require_idempotency_key) {
                                            Ok(plan) => plan,
                                            Err(response) => {
                                                let response = serde_json::to_string(&response).unwrap_or_default();
                                                if let Err(error) = write.send(WsMessage::Text(response.into())).await {
                                                    error!(%error, %conn_id, "failed idempotency-key response");
                                                    break;
                                                }
                                                continue;
                                            }
                                        };

                                        // Acknowledged UI effects must not wait inline for their
                                        // own event/ack, Execute permit, or duplicate producer.
                                        // Ack/input/detach stay in their unchanged Mutate lane.
                                        if req.method == "capabilities.ui.invoke" {
                                            match ui_dispatch.submit(&mut ui_effects, text.to_string(), req.id.clone(), caller_snapshot.clone(), plan.key.clone()).await {
                                                Ok(()) => continue,
                                                Err(response) => {
                                                    if let Err(error) = write.send(WsMessage::Text(response.into())).await {
                                                        error!(%error, %conn_id, "failed UI effect response");
                                                        break;
                                                    }
                                                    continue;
                                                }
                                            }
                                        }

                                        // Only audited reads leave the loop. The bounded scheduler owns
                                        // queueing, cancellation and writes of those responses.
                                        let mut response = if off_loop::dispatches_off_loop(&req.method) {
                                            let rpc = rpc_executor.clone();
                                            let peer = rpc_peer.clone();
                                            let request = req.clone();
                                            let text = text.to_string();
                                            let start = caller_snapshot.clone();
                                            let work = async move {
                                                rpc.execute(&text, &request, plan.without_cache(), &peer, &start).await
                                            };
                                            match off_loop_rpcs.submit(req.id.clone(), work) {
                                                Ok(()) => continue,
                                                Err(busy_response) => busy_response,
                                            }
                                        } else {
                                            rpc_executor.execute(&text, req, plan, &rpc_peer, &caller_snapshot).await
                                        };

                                        // Establish session state from a successful connect
                                        // handshake. LAN-trust: no auth, but the handshake
                                        // still records surface kind, clears first_message,
                                        // and tracks presence.
                                        if req.method == "connect" {
                                            if let Ok(mut resp) = serde_json::from_str::<JsonRpcResponse>(&response) {
                                                if resp.is_success() {
                                                    // Gateway-token authorization. Loopback ⇒
                                                    // operator (zero-config, no token). Remote ⇒
                                                    // validate device token, bootstrap ticket, or the
                                                    // legacy shared Gateway token presented in
                                                    // `connect` params. The decision lives in
                                                    // `connect::resolve_connect_auth`.
                                                    let params = req.params.as_ref();
                                                    let presented_token = params
                                                        .and_then(|p| p.get("token"))
                                                        .and_then(|v| v.as_str());
                                                    let device_token = params
                                                        .and_then(|p| p.get("device_token"))
                                                        .and_then(|v| v.as_str());
                                                    let bootstrap_ticket = params
                                                        .and_then(|p| p.get("bootstrap_ticket"))
                                                        .and_then(|v| v.as_str());
                                                    let device_id = params
                                                        .and_then(|p| p.get("device_id"))
                                                        .and_then(|v| v.as_str());
                                                    let device_name = params
                                                        .and_then(|p| p.get("device_name"))
                                                        .and_then(|v| v.as_str());

                                                    let auth_outcome = ctx.authorization.connect(
                                                        ctx.client_is_local,
                                                        crate::gateway::security::authorization::HandshakeCredentials {
                                                            shared_token: presented_token,
                                                            device_token,
                                                            bootstrap_ticket,
                                                            device_id,
                                                            device_name,
                                                        },
                                                    );

                                                    // Credential verdict only — "did this connection
                                                    // present something valid". The *role* it maps to
                                                    // is no longer decided here: per-user resolution
                                                    // (`resolve_stamped_identity`, below) owns that
                                                    // for both the stamp and the response, so there
                                                    // is exactly one answer to "who is this".
                                                    let (authorized, issued_device_token, authed_device_id) = match &auth_outcome {
                                                        crate::gateway::handlers::connect::ConnectAuthOutcome::Authorized { device_id } => (true, None, device_id.clone()),
                                                        crate::gateway::handlers::connect::ConnectAuthOutcome::BootstrapExchanged { device_token, device_id } => (true, Some(device_token.clone()), Some(device_id.clone())),
                                                        crate::gateway::handlers::connect::ConnectAuthOutcome::Unauthorized => (false, None, None),
                                                    };
                                                    // Bind this session to the paired device it authenticated
                                                    // as, so `gateway.devices.revoke` can close exactly this
                                                    // socket (and no other) the moment the revocation lands.
                                                    session_device_id.clone_from(&authed_device_id);
                                                    // A device-token reconnect (or fresh pairing) refreshes the
                                                    // paired device's `last_seen_at`, so the Paired-devices roster
                                                    // reflects real activity, not the pairing date. Token
                                                    // validation alone only touches the token row's `last_used_at`.
                                                    // The write is offloaded to the blocking-storage boundary so a
                                                    // slow SQLite UPDATE / contended mutex never stalls this async
                                                    // worker; best-effort, same as before.
                                                    if let (Some(store), Some(did)) =
                                                        (ctx.security_store.as_ref(), authed_device_id.as_deref())
                                                    {
                                                        let store = store.clone();
                                                        let did = did.to_string();
                                                        let _ = tokio::task::spawn_blocking(move || {
                                                            if let Err(e) = store.touch_device(&did) {
                                                                tracing::warn!(
                                                                    "touch_device({did}) failed: {e}"
                                                                );
                                                            }
                                                        })
                                                        .await;
                                                    }
                                                    // Forensic trail: a remote connection that
                                                    // failed the Gateway-token login wall. Bounded
                                                    // to <=10/60s/IP by the `Auth`-scope limiter,
                                                    // so a brute-force campaign self-throttles
                                                    // after ~10 recorded attempts. Loopback is the
                                                    // zero-config operator and never audited.
                                                    if crate::gateway::handlers::connect::should_audit_connect_failure(
                                                        authorized,
                                                        ctx.client_is_local,
                                                    ) {
                                                        if let Some(log) = ctx.audit_log.as_ref() {
                                                            log.log(crate::security::audit::AuditEntry::auth_failure(
                                                                ctx.client_ip.to_string(),
                                                                "remote connect rejected: no valid Gateway credential",
                                                            )).await;
                                                        }
                                                    }
                                                    // Role + user for the login-wall gate and the
                                                    // config-tier tool gate. See
                                                    // `resolve_stamped_identity` (pure, unit-tested)
                                                    // for the decision rules. The very same verdict
                                                    // is echoed to the client in the response overlay
                                                    // below.
                                                    //
                                                    // The FINAL verdict is derived under the connection-map
                                                    // write guard (held through the stamp below), so it is
                                                    // serialized against `revoke_device_and_kick`, which
                                                    // writes the store revoke under the same guard: a
                                                    // handshake that raced a revoke sees the device
                                                    // unapproved (guest / no user / unverified) and can never
                                                    // restore a verified identity after the clear. No map
                                                    // entry ⇒ fail closed. The echo below derives from this
                                                    // same verdict, so echo and stamp cannot disagree.
                                                    let mut conns = ctx.connections.write().await;
                                                    //
                                                    // The credential itself is RE-VALIDATED here, under the
                                                    // same guard (sync, no await): `resolve_connect_auth` ran
                                                    // before the lock, and a revoke + re-pair of the same
                                                    // device id in between would make `is_device_approved`
                                                    // true again for a now-dead token. The fresh result gates
                                                    // authorization and is the sole source of the
                                                    // credential-verified device id (never the request's
                                                    // claimed id; node admission below cannot reach it).
                                                    let (authorized, resolved_user, resolved_role, verified_user, token_id) =
                                                        if conns.contains_key(&conn_id) {
                                                            let (fresh_ok, fresh_credential) =
                                                                ctx.authorization.revalidate_connect(
                                                                    &auth_outcome,
                                                                    req.params.as_ref(),
                                                                    presented_token,
                                                                    ctx.client_is_local,
                                                                );
                                                            let authorized = authorized && fresh_ok;
                                                            let (u, r, v) = auth::finalize_handshake_identity(
                                                                authorized,
                                                                ctx.client_is_local,
                                                                authed_device_id.as_deref(),
                                                                fresh_credential.as_ref().map(|c| c.device_id.as_str()),
                                                                ctx.security_store.as_deref(),
                                                            );
                                                            let token_id = fresh_credential
                                                                .filter(|_| v.is_some())
                                                                .map(|c| c.token_id);
                                                            (authorized, u, r, v, token_id)
                                                        } else {
                                                            (false, None, "guest", None, None)
                                                        };
                                                    // What the client is told, and what the event
                                                    // scope grants. A connect can be
                                                    // credential-authorized yet resolve to no
                                                    // principal (deactivated / dangling user); the
                                                    // login wall already treats that as guest, so the
                                                    // response and the scope must agree — otherwise
                                                    // the client is told `authorized: true` and
                                                    // handed a dead UI in which every later frame is
                                                    // refused, while a wildcard scope keeps streaming
                                                    // guarded topics (approval banners,
                                                    // config.changed) to a principal that no longer
                                                    // exists. For every pre-P0 shape (loopback,
                                                    // shared token, unbound device, unauthorized)
                                                    // this triple is byte-identical to what the old
                                                    // credential-only `panel_role`/`authorized` pair
                                                    // produced.
                                                    let (echo_role, holds_authority, needs_token) =
                                                        connect_verdict(authorized, resolved_role);
                                                    // Handshake-proved user: only a credential-proved
                                                    // `credential_verified_device_id` (never the request's own
                                                    // claim) bound to `resolved_user` in the store yields one;
                                                    // implicit owner / shared token stay `None`.
                                                    // Server-derived identity markers for the response.
                                                    // `device_id` is only ever the id a *validated*
                                                    // credential resolved to (never the client's own
                                                    // claim) and `user_id` is the user that device is
                                                    // bound to; both stay absent for credential-less
                                                    // connects so the pre-existing response is
                                                    // unchanged. Cloned here because the stamp below
                                                    // moves `resolved_user`.
                                                    let (workspace_hello, granted) = if holds_authority
                                                        && paired_store.is_some()
                                                        && authed_device_id.is_some()
                                                        && token_id.is_some()
                                                        && verified_user.is_some()
                                                        && verified_user == resolved_user
                                                    {
                                                        remote_workspace_hello(req, &conn_id)
                                                    } else {
                                                        Default::default()
                                                    };
                                                    let echo_identity: Option<(String, Option<String>)> =
                                                        if holds_authority {
                                                            authed_device_id
                                                                .clone()
                                                                .map(|d| (d, verified_user.clone()))
                                                        } else {
                                                            None
                                                        };
                                                    {
                                                        if let Some(state) = conns.get_mut(&conn_id) {
                                                            // Record the surface identity: client-declared
                                                            // kind, else inferred from loopback (same-machine
                                                            // attach ⇒ desktop-class).
                                                            let declared = req
                                                                .params
                                                                .as_ref()
                                                                .and_then(|p| p.get("channel_kind"))
                                                                .and_then(|v| v.as_str());
                                                            let kind = match crate::gateway::surface::SurfaceKind::from_opt_str(declared) {
                                                                crate::gateway::surface::SurfaceKind::Unknown if ctx.client_is_local => {
                                                                    crate::gateway::surface::SurfaceKind::Desktop
                                                                }
                                                                other => other,
                                                            };
                                                            state.channel_kind = Some(kind);
                                                            state.first_message = false;
                                                            // Event scope follows the RESOLVED role,
                                                            // through the single authority shared with
                                                            // the live re-stamp in `handlers::users`.
                                                            // Operator ⇒ the `"*"` wildcard, so
                                                            // EventScopeGuard keeps delivering guarded
                                                            // topics (approval banners, config.changed).
                                                            // Member and walled ⇒ no scopes; that is not
                                                            // a blackout, `can_receive` is default-allow
                                                            // and only the guarded prefixes stop.
                                                            //
                                                            // Keying on the role rather than
                                                            // `holds_authority` is equivalent for every
                                                            // pre-P0 shape — `resolve_stamped_identity`
                                                            // returns `"guest"` whenever `!authorized`,
                                                            // so `holds_authority == (role != "guest")`.
                                                            // It differs in exactly one case, which is
                                                            // the bug being fixed: a member holds
                                                            // authority (the login wall admits him) yet
                                                            // must not hold the admin event scope.
                                                            state.permissions =
                                                                crate::gateway::event_scope::scope_for_role(
                                                                    resolved_role,
                                                                );
                                                            state.caller_role = resolved_role.to_string();
                                                            state.caller_user = resolved_user;
                                                            _management = rpc_peer.bind_management();
                                                            state.verified_user = verified_user;
                                                            state.verified_device_token_id = token_id;
                                                            state.replace_remote_workspace(granted);
                                                            // Device binding for the per-device revoke.
                                                            // Same value as the connection-local latch
                                                            // above, written under this one lock: the
                                                            // local serves the per-event hot path (no
                                                            // lock per event), this copy serves
                                                            // `invalidate_device_sessions`, which has
                                                            // only the shared map to look in.
                                                            state.device_id.clone_from(&authed_device_id);
                                                        }
                                                    }
                                                    drop(conns);
                                                    // Cluster: a node both *enrolls* and *registers*
                                                    // inside this one `connect`. Enrollment cannot be
                                                    // its own RPC — `connect` is the only frame that
                                                    // clears the first-message rule AND precedes the
                                                    // login wall, so a remote (LAN) node has no other
                                                    // way to obtain an id. `admit_node` mints on first
                                                    // boot, adopts the operator's pre-enrolled row by
                                                    // name, and REFUSES a node whose device record was
                                                    // revoked by `cluster.deregister` (otherwise the
                                                    // node just resurrects itself on its next backoff).
                                                    let node_result = match node_connect_claim(
                                                        req.params.as_ref(),
                                                    ) {
                                                        Some(claim) => {
                                                            // The admission path touches SQLite (a
                                                            // read, maybe a write) and takes the
                                                            // process-wide name lock — a `std` mutex held
                                                            // across that I/O. Running it on a Tokio
                                                            // worker would block the whole runtime behind
                                                            // it, so the WHOLE read-then-write sequence
                                                            // (lock included) runs on a blocking thread.
                                                            // Nothing is held across the await: the
                                                            // connection guard was released above.
                                                            let admission = match ctx.security_store.clone() {
                                                                Some(store) => {
                                                                    let presented_id = claim.presented_id.clone();
                                                                    let device_name = claim.device_name.clone();
                                                                    match tokio::task::spawn_blocking(move || {
                                                                        crate::cluster::admit_node(
                                                                            &store,
                                                                            presented_id.as_deref(),
                                                                            &device_name,
                                                                        )
                                                                    })
                                                                    .await
                                                                    {
                                                                        Ok(admission) => admission,
                                                                        Err(e) => {
                                                                            // The blocking task could not be run to
                                                                            // completion. Treat it exactly like a
                                                                            // store outage: retryable, never an
                                                                            // admission.
                                                                            warn!(
                                                                                error = %e,
                                                                                "node admission task failed; the node will retry"
                                                                            );
                                                                            crate::cluster::NodeAdmission::StoreUnavailable {
                                                                                detail: format!(
                                                                                    "the node admission task did not complete ({e})"
                                                                                ),
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                                None => {
                                                                    // No store wired (probe/test server):
                                                                    // LAN-trust degrade — keep the node usable.
                                                                    crate::cluster::NodeAdmission::Admitted {
                                                                        node_id: claim
                                                                            .presented_id
                                                                            .clone()
                                                                            .unwrap_or_else(|| conn_id.clone()),
                                                                        minted: false,
                                                                    }
                                                                }
                                                            };
                                                            Some((claim, admission))
                                                        }
                                                        None => None,
                                                    };

                                                    let node_payload = match &node_result {
                                                        Some((
                                                            claim,
                                                            crate::cluster::NodeAdmission::Admitted {
                                                                node_id,
                                                                minted,
                                                            },
                                                        )) => {
                                                            if crate::cluster::maybe_register_node(
                                                                &ctx.node_registry,
                                                                Some("node"),
                                                                node_id,
                                                                &conn_id,
                                                                req.params.as_ref(),
                                                                &rpc_channel_for_node,
                                                            ) {
                                                                // Publish the name the REGISTRY stored, not
                                                                // the raw string from the connect frame. The
                                                                // registry bounds it (≤128 bytes) and both
                                                                // `node.disconnected` arms publish that
                                                                // bounded name, so publishing the raw peer
                                                                // string here made the two events disagree —
                                                                // and a peer could fan a multi-megabyte name
                                                                // out to every admin subscriber of `node.**`.
                                                                let registered_name = ctx
                                                                    .node_registry
                                                                    .node_identity_by_conn(&conn_id)
                                                                    .map(|(_, name)| name)
                                                                    .unwrap_or_else(|| claim.device_name.clone());
                                                                if let Err(e) = ctx.event_bus.publish_json(&TopicEvent::new(
                                                                    "node.connected",
                                                                    serde_json::json!({"node_id": node_id, "name": registered_name, "conn_id": &conn_id}),
                                                                )) {
                                                                tracing::warn!(
                                                                    error = %e,
                                                                    node_id = %node_id,
                                                                    conn_id = %conn_id,
                                                                    "failed to publish node.connected event"
                                                                );
                                                            }
                                                                // Stamp last_seen so the offline half of
                                                                // environments.list stays honest.
                                                                if let Some(store) = ctx.security_store.as_ref() {
                                                                    cleanup::touch_device_last_seen(store.clone(), node_id.clone()).await;
                                                                }
                                                            }
                                                            Some(serde_json::json!({
                                                                "node_id": node_id,
                                                                "status": "registered",
                                                                // The node persists its id only when we
                                                                // say it is new; a reconnect is a no-op.
                                                                "persist": minted,
                                                            }))
                                                        }
                                                        Some((
                                                            _,
                                                            crate::cluster::NodeAdmission::Deregistered {
                                                                node_id,
                                                            },
                                                        )) => {
                                                            warn!(
                                                                "Refusing node {}: device record was revoked by cluster.deregister",
                                                                node_id
                                                            );
                                                            // `reason_code` names the CASE: the node client
                                                            // picks the operator's recovery step from it, so a
                                                            // revoked credential and an ambiguous name cannot
                                                            // read alike. `reason` carries the center-side
                                                            // detail. Both are additive — an older node
                                                            // client ignores them and keeps its generic
                                                            // message.
                                                            Some(serde_json::json!({
                                                                "node_id": node_id,
                                                                "status": "deregistered",
                                                                "reason_code": "revoked",
                                                                "reason": "this node's device record was revoked \
                                                                           by cluster.deregister; its identity is dead \
                                                                           and the center will refuse it forever",
                                                            }))
                                                        }
                                                        Some((
                                                            _,
                                                            crate::cluster::NodeAdmission::IdentityConflict {
                                                                node_id,
                                                            },
                                                        )) => {
                                                            warn!(
                                                                "Refusing node {}: that id already belongs to a \
                                                                 non-node device row (a paired Panel or an \
                                                                 operator device), not an enrolled node",
                                                                node_id
                                                            );
                                                            // Same terminal wire status as a deregistration:
                                                            // the node client treats it as "stop retrying,
                                                            // an operator must intervene", which is exactly
                                                            // right for an id collision. Keeping one status
                                                            // avoids rippling a new verdict into the node
                                                            // client for a case only an operator can fix.
                                                            // `reason_code` tells the client WHICH operator
                                                            // step applies (an id collision is not a revoked
                                                            // credential — the node's own file is fine).
                                                            Some(serde_json::json!({
                                                                "node_id": node_id,
                                                                "status": "deregistered",
                                                                "reason_code": "identity_conflict",
                                                                "reason": "that id already belongs to a non-node \
                                                                           device (a paired Panel or an operator \
                                                                           device), not to an enrolled node",
                                                            }))
                                                        }
                                                        Some((
                                                            _,
                                                            crate::cluster::NodeAdmission::Ambiguous {
                                                                name,
                                                                count,
                                                            },
                                                        )) => {
                                                            warn!(
                                                                "Refusing node '{}': {count} enrolled nodes share this name",
                                                                name
                                                            );
                                                            // Same terminal wire status as a
                                                            // deregistration: only an operator can repair the
                                                            // duplicates, so the node must stop retrying.
                                                            // The `reason` field carries the specificity —
                                                            // no new status vocabulary, and an older node
                                                            // client ignores the extra field.
                                                            Some(serde_json::json!({
                                                                "status": "deregistered",
                                                                "reason_code": "ambiguous_name",
                                                                "reason": format!(
                                                                    "{count} enrolled nodes share the name '{name}'; an operator must deregister the duplicates by id"
                                                                ),
                                                            }))
                                                        }
                                                        Some((
                                                            _,
                                                            crate::cluster::NodeAdmission::StoreUnavailable {
                                                                detail,
                                                            },
                                                        )) => {
                                                            warn!(
                                                                "Cannot admit node: {detail}; the node will retry"
                                                            );
                                                            // NO node payload at all: the node client treats
                                                            // a reply without `result.node` as "the center did
                                                            // not register this node" and retries with backoff.
                                                            // A payload here would either register a node the
                                                            // center cannot see or make the refusal terminal —
                                                            // both wrong for a transient store outage.
                                                            None
                                                        }
                                                        None => None,
                                                    };

                                                    // Echo the verdict so the Panel renders the login
                                                    // wall / token box when unauthorized, and unlocks
                                                    // the app when authorized. The echoed role is the
                                                    // RESOLVED one (`resolve_stamped_identity`), not
                                                    // the credential-only `panel_role` guess — the
                                                    // client must be told the authority it actually
                                                    // holds, or a member renders an operator UI whose
                                                    // admin surfaces all fail, and a deactivated
                                                    // user's still-valid device is told it is a fully
                                                    // authorized operator while the wall refuses
                                                    // every frame it sends. No new vocabulary: a
                                                    // walled resolution reuses the existing
                                                    // guest/needs_token shape.
                                                    if let Some(obj) = resp
                                                        .result
                                                        .as_mut()
                                                        .and_then(serde_json::Value::as_object_mut)
                                                    {
                                                        obj.insert(
                                                            "role".to_string(),
                                                            serde_json::Value::String(
                                                                echo_role.to_string(),
                                                            ),
                                                        );
                                                        obj.insert(
                                                            "authorized".to_string(),
                                                            serde_json::Value::Bool(holds_authority),
                                                        );
                                                        obj.insert(
                                                            "needs_token".to_string(),
                                                            serde_json::Value::Bool(needs_token),
                                                        );
                                                        if let Some(hello) = workspace_hello {
                                                            obj.insert("workspace_hello".into(), hello);
                                                        }
                                                        if let Some(dt) = issued_device_token {
                                                            obj.insert(
                                                                "device_token".to_string(),
                                                                serde_json::Value::String(dt),
                                                            );
                                                        }
                                                        if let Some((did, uid)) = echo_identity {
                                                            obj.insert(
                                                                "device_id".to_string(),
                                                                serde_json::Value::String(did),
                                                            );
                                                            if let Some(uid) = uid {
                                                                obj.insert(
                                                                    "user_id".to_string(),
                                                                    serde_json::Value::String(uid),
                                                                );
                                                            }
                                                        }
                                                        if let Some(node) = node_payload {
                                                            obj.insert("node".to_string(), node);
                                                        }
                                                    }
                                                    response =
                                                        serde_json::to_string(&resp).unwrap_or(response);

                                                    // Track presence for this connect. A device-token or
                                                    // bootstrap session carries the paired device_id for honest
                                                    // roster attribution; loopback and legacy shared-token stay
                                                    // None (not bound to a specific paired device).
                                                    {
                                                        let conns = ctx.connections.read().await;
                                                        if let Some(state) = conns.get(&conn_id) {
                                                            let presence_entry = PresenceEntry {
                                                                conn_id: conn_id.clone(),
                                                                device_id: authed_device_id.clone(),
                                                                device_name: state.metadata.get("client_name").cloned().unwrap_or_else(|| "Unknown".to_string()),
                                                                platform: state.metadata.get("platform").cloned().unwrap_or_else(|| "unknown".to_string()),
                                                                role: crate::gateway::presence::ConnectionRole::User,
                                                                connected_at: chrono::Utc::now(),
                                                                last_heartbeat: chrono::Utc::now(),
                                                            };
                                                            drop(conns);
                                                            ctx.presence.upsert(conn_id.clone(), presence_entry);
                                                            ctx.state_versions.bump_presence();
                                                            if let Err(e) = ctx.event_bus.publish_json(&TopicEvent::new("presence.joined", serde_json::json!({"conn_id": &conn_id})).with_state_version(ctx.state_versions.snapshot())) {
                                                                tracing::warn!(
                                                                    error = %e,
                                                                    conn_id = %conn_id,
                                                                    "failed to publish presence.joined event"
                                                                );
                                                            }
                                                        }
                                                    }

                                                }
                                            }
                                        }

                                        response
                                    }
                                }
                            }
                            Err(e) => {
                                serde_json::to_string(&JsonRpcResponse::error(
                                    None,
                                    PARSE_ERROR,
                                    format!("Parse error: {e}"),
                                ))
                                .unwrap_or_default()
                            }
                        };

                        if let Err(error) = write.send(WsMessage::Text(response.into())).await {
                            error!(%conn_id, %error, "Failed to send Gateway response");
                            break;
                        }
                    }
                    Some(Ok(WsMessage::Binary(data))) => {
                        // Binary messages are not supported in JSON-RPC
                        warn!("Received unexpected binary message from {}: {} bytes", conn_id, data.len());
                    }
                    Some(Ok(WsMessage::Ping(data))) => {
                        debug!("Received ping from {}", conn_id);
                        if let Err(e) = write.send(WsMessage::Pong(data)).await {
                            error!("Failed to send pong: {}", e);
                            break;
                        }
                    }
                    Some(Ok(WsMessage::Pong(_))) => {
                        debug!("Received pong from {}", conn_id);
                    }
                    Some(Ok(WsMessage::Close(frame))) => {
                        info!("Connection closed by {}: {:?}", conn_id, frame);
                        break;
                    }
                    Some(Err(e)) => {
                        error!("WebSocket error from {}: {}", conn_id, e);
                        break;
                    }
                    None => {
                        info!("Connection stream ended: {}", conn_id);
                        break;
                    }
                }
            }
            // Forward events to client (with subscription filtering)
            event = client_event_rx.recv() => {
                match event {
                    Ok(event_json) => {
                        // One shared admission decision for every connection kind;
                        // see `event_admission::admit_event`.
                        match event_admission::admit_event(
                            &ctx,
                            &conn_id,
                            session_device_id.as_deref(),
                            event_json,
                        )
                        .await
                        {
                            EventVerdict::Skip | EventVerdict::ChatPresentation(_) | EventVerdict::DirectoryInvalidation(..) => continue,
                            EventVerdict::Send(wire_json) => {
                                if let Err(e) = write.send(WsMessage::Text(wire_json.into())).await {
                                    error!("Failed to send event to {}: {}", conn_id, e);
                                    break;
                                }
                            }
                            EventVerdict::Close(reason) => {
                                let _ = write
                                    .send(WsMessage::Close(Some(CloseFrame {
                                        code: 4001,
                                        reason: reason.into(),
                                    })))
                                    .await;
                                break;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        buffer_metrics.add_overflow(n);
                        warn!(
                            "Event forwarder lagged for {}, dropped {} events, total overflow={}",
                            conn_id,
                            n,
                            buffer_metrics.overflow()
                        );
                        // Tell the client why before tearing the socket down.
                        // The panel/notification-bridge can surface the warning
                        // and reconnect, instead of seeing a random drop.
                        // Best-effort: the connection is already in trouble.
                        let diag = overflow_warning_frame(n, buffer_metrics.overflow());
                        let _ = write.send(WsMessage::Text(diag.into())).await;
                        let _ = write
                            .send(WsMessage::Close(Some(CloseFrame {
                                code: 1008,
                                reason: "slow consumer".into(),
                            })))
                            .await;
                        break;
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        debug!("Event forwarder closed for {}", conn_id);
                        break;
                    }
                }
            }
            // Responses of read-only RPCs dispatched off-loop, written in
            // completion order (each carries its own JSON-RPC id).
            Some(response) = off_loop_rpcs.next_response(), if !off_loop_rpcs.is_empty() => {
                if let Err(e) = write.send(WsMessage::Text(response.into())).await {
                    error!("Failed to send response to {}: {}", conn_id, e);
                    break;
                }
            }
            Some(response) = ui_effects.next_response(), if !ui_effects.is_empty() => {
                if let Err(error) = write.send(WsMessage::Text(response.into())).await {
                    error!(%error, %conn_id, "failed UI effect completion response");
                    break;
                }
            }
            // Reverse-RPC outbound: write server-initiated frames verbatim.
            // Full JSON-RPC request strings produced by ReverseRpcChannel::call();
            // no filtering, no wrapping.
            frame = rpc_out_rx.recv(), if rpc_open => {
                match frame {
                    Some(text) => {
                        if let Err(e) = write.send(WsMessage::Text(text.into())).await {
                            error!("Failed to send reverse-rpc frame to {}: {}", conn_id, e);
                            break;
                        }
                    }
                    None => {
                        // All senders dropped; disable this arm so select stops
                        // polling an always-ready closed receiver (no spin).
                        rpc_open = false;
                    }
                }
            }
            // Slow-consumer teardown: a reverse-RPC call detected the outbound
            // queue wedged (peer stopped draining = half-open / slow consumer) and
            // fired this. Break to the shared cleanup below, which deregisters the
            // node, emits `node.disconnected`, cancels in-flight calls and drops
            // the socket — so the node reconnects instead of holding a registry
            // slot the inbound idle-watchdog can't reclaim for a write-only wedge.
            _ = rpc_close.notified() => {
                warn!(
                    "Reverse-RPC outbound wedged for {}; closing connection (slow consumer)",
                    conn_id
                );
                break;
            }
            // Server-initiated WS Ping + inbound idle watchdog
            _ = ping_timer.tick() => {
                // Global-hop overflow watchdog. The bus->buffer forwarder drops
                // events on transient lag and records them on the shared metric
                // (without access to this socket). If any overflow has accrued,
                // apply the same slow-consumer policy as the per-client drain arm:
                // warn the client to reconnect, then close 1008 so it re-syncs from
                // the hello snapshot. Bounded by the ping interval; the client just
                // misses some events until then, which the resync recovers.
                let overflow_now = buffer_metrics.overflow();
                if overflow_now > 0 {
                    let dropped = overflow_now;
                    warn!(
                        "Event bus overflow for {} ({} dropped, total {}); closing for reconnect",
                        conn_id, dropped, overflow_now
                    );
                    let diag = overflow_warning_frame(dropped, overflow_now);
                    let _ = write.send(WsMessage::Text(diag.into())).await;
                    let _ = write
                        .send(WsMessage::Close(Some(CloseFrame {
                            code: 1008,
                            reason: "slow consumer".into(),
                        })))
                        .await;
                    break;
                }

                let idle_for = last_activity_at.elapsed();
                if idle_for > idle_timeout {
                    warn!(
                        "Idle timeout for {} (no inbound for {}s, threshold {}s); closing",
                        conn_id,
                        idle_for.as_secs(),
                        idle_timeout.as_secs(),
                    );
                    let _ = write
                        .send(WsMessage::Close(Some(CloseFrame {
                            code: 1008,
                            reason: "idle timeout".into(),
                        })))
                        .await;
                    break;
                }
                if let Err(e) = write.send(WsMessage::Ping(Default::default())).await {
                    debug!("Ping send failed for {} ({}); closing", conn_id, e);
                    break;
                }
            }
        }
        }
    }).await;

    if network_stop.is_cancelled() {
        let _ = tokio::time::timeout(
            super::NETWORK_DRAIN_TIMEOUT / 3,
            write.send(network_close()),
        )
        .await;
    }

    // Drop queued and abort active off-loop RPCs BEFORE cleanup, waiting at most
    // `off_loop::OFF_LOOP_SHUTDOWN_GRACE`: a task stuck in a sync section must
    // not hold teardown hostage (it is cancelled at its next yield point).
    ui_effects.stop();
    if let Some(service) = &ctx.thought_translation {
        service.close_connection(&conn_id);
    }
    crate::gateway::capability_ui::close_connection_surfaces(&conn_id).await;
    ui_effects.join().await;
    off_loop_rpcs.shutdown().await;
    cleanup::run_cleanup(&conn_id, &ctx, &rpc_pending).await;
    Ok(())
}

async fn drain_network_traffic(
    stop: &tokio_util::sync::CancellationToken,
    traffic: impl std::future::Future,
) {
    tokio::pin!(traffic);
    tokio::select! {
        _ = &mut traffic => {},
        _ = stop.cancelled() => {
            let _ = tokio::time::timeout(super::NETWORK_DRAIN_TIMEOUT / 2, traffic).await;
        }
    }
}

fn network_close() -> WsMessage {
    WsMessage::Close(Some(CloseFrame {
        code: 1001,
        reason: "Gateway network stopped".into(),
    }))
}

#[cfg(test)]
mod response_frame_tests {
    use super::*;

    /// A peer that answers `"result": null` HAS answered: the frame must be
    /// recognised as a response, otherwise the pending reverse-RPC call waits
    /// out its full timeout even though the peer completed. serde maps JSON
    /// `null` to `None`, so only the KEY's presence tells the two apart.
    #[tokio::test]
    async fn ui_display_is_admitted_only_to_its_owner_connection() {
        use crate::capability::descriptor::CapabilityId;
        use crate::capability::ownership::{
            LifetimeScope, OwnerRef, OwnershipTree, VisibilityScope,
        };
        use crate::capability::policy_runtime::CapabilityCallContext;
        use crate::capability::projection_host::ProjectionHost;
        use crate::capability::provider::{
            ProviderHandle, ProviderId, ProviderLifecycle, ProviderTransport,
        };
        use crate::capability::special::{CapabilityHandlerRegistry, SpecialRegistration};
        use crate::capability::ui_surface::UiSurface;
        let root = tempfile::tempdir().unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let memory = crate::memory::runtime::MemoryRuntime::new(
            crate::memory::runtime::MemoryRuntimeConfig {
                metadata_path: root.path().join("memory.db"),
                note_memory_dir: root.path().join("notes"),
                retrieval_tuning: Default::default(),
            },
            tree.clone(),
        );
        let policy = crate::capability::production_init::build_capability_policy(
            &crate::Config::default(),
            tree.clone(),
        )
        .unwrap();
        let specials = CapabilityHandlerRegistry::new();
        let host = ProjectionHost::mount_with_runtime_and_events(
            crate::tools::registry::ToolHandlerRegistry::new(),
            tree,
            memory,
            specials.clone(),
            policy,
            Arc::new(crate::capability::events::InMemoryEventStream::default()),
            false,
            None,
        );
        assert!(host.wait_until_ready().await);
        // Never install a process-global host: both the production gate and this
        // isolated fixture use the same concrete host/source lookup below.
        let surface_id = format!("current-mount-{}", uuid::Uuid::new_v4());
        let id = CapabilityId {
            namespace: "aleph/ui".into(),
            name: surface_id.clone(),
        };
        let mount = |generation| {
            let call = CapabilityCallContext::from_trusted_parts(
                OwnerRef::Runtime,
                Some("alice".into()),
                None,
                None,
                Some("conn-a".into()),
                "current-mount-fixture".into(),
            );
            let surface = Arc::new(UiSurface::new(
                aleph_protocol::capability::UiAttachment {
                    surface_id: surface_id.clone(),
                    mount_generation: generation,
                },
                call,
                Arc::new(|_| Ok(())),
            ));
            let mut descriptor = crate::capability::ui::descriptor();
            descriptor.id = id.clone();
            descriptor.lifetime = LifetimeScope::Session;
            descriptor.visibility = VisibilityScope {
                principal: Some("alice".into()),
                ..Default::default()
            };
            let _ = host
                .facade()
                .bind_terminal_session(id.clone(), descriptor.visibility.clone())
                .unwrap();
            let provider = ProviderHandle::new(ProviderLifecycle::ready(
                ProviderId::new(format!("fixture/{surface_id}/{generation}")).unwrap(),
                ProviderTransport::InProcess,
            ));
            let registration = specials
                .register_with_handle(
                    SpecialRegistration::new(
                        descriptor,
                        crate::capability::ui::schema(),
                        surface.clone(),
                        provider,
                    )
                    .with_ui_surface(surface.clone()),
                )
                .unwrap();
            (surface, registration)
        };
        let (first_surface, first_mount) = mount(7);
        let event = serde_json::json!({"connection_id":"conn-a", "surface_id":surface_id, "mount_generation":7});
        let admitted = |data: Option<&serde_json::Value>, connection: &str| {
            ui_display_admits_connection_at_host(
                "capabilities.ui.display",
                data,
                connection,
                Some(host.as_ref()),
            )
        };
        let mut facts = vec![
            ("real own current mount", admitted(Some(&event), "conn-a")),
            ("foreign connection", !admitted(Some(&event), "conn-b")),
            ("missing frame", !admitted(None, "conn-a")),
            (
                "missing actual host",
                !ui_display_admits_connection_at_host(
                    "capabilities.ui.display",
                    Some(&event),
                    "conn-a",
                    None,
                ),
            ),
        ];
        for invalid in [
            serde_json::json!({"connection_id":"conn-a"}),
            serde_json::json!({"connection_id":"conn-a", "surface_id":surface_id}),
            serde_json::json!({"connection_id":"conn-a", "surface_id":surface_id, "mount_generation":"7"}),
            serde_json::json!({"connection_id":"conn-a", "surface_id":surface_id, "mount_generation":-1}),
            serde_json::json!({"connection_id":"conn-a", "surface_id":surface_id, "mount_generation":6}),
            serde_json::json!({"connection_id":"conn-a", "surface_id":"missing-surface", "mount_generation":7}),
            serde_json::json!({"connection_id":"conn-b", "surface_id":surface_id, "mount_generation":7}),
        ] {
            facts.push((
                "missing/malformed/stale/forged attachment",
                !admitted(Some(&invalid), invalid["connection_id"].as_str().unwrap()),
            ));
        }
        first_surface.close().await.unwrap();
        facts.push(("closed current surface", !admitted(Some(&event), "conn-a")));
        let _ = first_mount.dispose();
        facts.push(("withdrawn mount", !admitted(Some(&event), "conn-a")));
        let (replacement_surface, replacement_mount) = mount(8);
        let replacement = serde_json::json!({"connection_id":"conn-a", "surface_id":surface_id, "mount_generation":8});
        facts.push((
            "old mount cannot inherit replacement",
            !admitted(Some(&event), "conn-a"),
        ));
        facts.push((
            "real replacement own positive",
            admitted(Some(&replacement), "conn-a"),
        ));
        facts.push((
            "unrelated topic compatibility",
            ui_display_admits_connection_at_host("session.created", Some(&event), "conn-b", None),
        ));
        replacement_surface.close().await.unwrap();
        let _ = replacement_mount.dispose();
        facts.push((
            "replacement withdrawn",
            !admitted(Some(&replacement), "conn-a"),
        ));
        // Close all fixture-owned workers before asserting the observed facts.
        let closed = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            host.clone().close_and_await(),
        )
        .await
        .unwrap();
        assert!(closed.source_joined && closed.applier_joined);
        for (scenario, observed) in facts {
            assert!(observed, "current mount gate: {scenario}");
        }
    }

    #[test]
    fn unrelated_events_and_legacy_ui_frames_remain_admitted() {
        let event = serde_json::json!({"connection_id": "conn-a"});
        assert!(ui_display_admits_connection(
            "session.created",
            Some(&event),
            "conn-b"
        ));
        assert!(!ui_display_admits_connection(
            "capabilities.ui.display",
            None,
            "conn-b"
        ));
    }

    #[test]
    fn a_null_result_frame_is_a_response() {
        let resp = parse_response_frame(r#"{"jsonrpc":"2.0","id":"rpc-0","result":null}"#)
            .expect("a null result is still a completed response");
        assert_eq!(resp.id, Some(serde_json::json!("rpc-0")));
        assert!(resp.result.is_none());
        assert!(resp.error.is_none());
    }

    #[test]
    fn a_result_frame_is_a_response() {
        let resp = parse_response_frame(r#"{"jsonrpc":"2.0","id":7,"result":{"ok":true}}"#)
            .expect("a result frame is a response");
        assert_eq!(resp.id, Some(serde_json::json!(7)));
    }

    #[test]
    fn an_error_frame_is_a_response() {
        let resp = parse_response_frame(
            r#"{"jsonrpc":"2.0","id":"rpc-1","error":{"code":-32000,"message":"boom"}}"#,
        )
        .expect("an error frame is a response");
        assert_eq!(resp.id, Some(serde_json::json!("rpc-1")));
        assert!(resp.error.is_some());
    }

    /// A request carries a `method` — it is never a response, whatever else it
    /// carries. (The node's `tool.call` request and the center's
    /// `node.approval.request` both land here.)
    #[test]
    fn a_request_frame_is_not_a_response() {
        assert!(parse_response_frame(
            r#"{"jsonrpc":"2.0","id":"rpc-2","method":"tool.call","params":{"tool":"bash"}}"#
        )
        .is_none());
    }

    /// No `id` ⇒ notification, not a response.
    #[test]
    fn a_notification_frame_is_not_a_response() {
        assert!(
            parse_response_frame(r#"{"jsonrpc":"2.0","method":"connect","params":{}}"#).is_none()
        );
    }

    /// An `id` with neither a `result` nor an `error` key is not a response —
    /// it stays on the request path (and its parse-error reply is unchanged).
    #[test]
    fn a_frame_without_result_or_error_is_not_a_response() {
        assert!(parse_response_frame(r#"{"jsonrpc":"2.0","id":"rpc-3"}"#).is_none());
    }

    /// A `null` id is not an id: serde maps it to `None`, so the frame cannot
    /// be routed to a pending call.
    #[test]
    fn a_null_id_frame_is_not_a_response() {
        assert!(
            parse_response_frame(r#"{"jsonrpc":"2.0","id":null,"result":{"ok":true}}"#).is_none()
        );
    }

    /// Malformed input is not a response — the caller falls through to the
    /// request path, which answers with the parse error.
    #[test]
    fn a_malformed_frame_is_not_a_response() {
        assert!(parse_response_frame("not json").is_none());
        assert!(parse_response_frame("[]").is_none());
    }
}

#[cfg(test)]
fn mount_model_policy_fixture(server: &mut crate::gateway::server::GatewayServer) {
    use crate::gateway::{event_bus::GatewayEventBus, handlers::providers};
    let config = std::sync::Arc::new(tokio::sync::RwLock::new(crate::Config::default()));
    let events = std::sync::Arc::new(GatewayEventBus::new());
    server
        .handlers_mut()
        .register("providers.model_policy.get", {
            let config = config.clone();
            move |request| providers::handle_model_policy_get(request, config.clone())
        });
    server
        .handlers_mut()
        .register("providers.model_policy.update", move |request| {
            providers::handle_model_policy_update(request, config.clone(), events.clone())
        });
}
