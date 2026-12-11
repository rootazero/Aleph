//! WebSocket Gateway for Moltbot-style architecture
//!
//! Provides a centralized control plane for all agent interactions.
//! The Gateway acts as a WebSocket server that clients connect to for
//! sending commands and receiving events using JSON-RPC 2.0 protocol.
//!
//! # Features
//!
//! - **JSON-RPC 2.0**: Standard request/response protocol
//! - **Event Broadcasting**: Push events to all connected clients
//! - **Bearer Token Auth**: Secure connection authentication
//! - **Device Pairing**: QR code / PIN-based pairing flow
//!
//! # Example
//!
//! ```rust,ignore
//! use alephcore::gateway::GatewayServer;
//! use std::net::SocketAddr;
//!
//! let addr: SocketAddr = "127.0.0.1:18790".parse().unwrap();
//! let server = GatewayServer::new(addr);
//! server.run().await?;
//! ```

// Social Connectivity: Link data models (always compiled)

pub mod admin_api;
pub mod announce_delivery;
pub mod browser_provider;
pub mod btw;
pub mod capability_events;
#[cfg(test)]
mod capability_events_tests;
#[cfg(test)]
mod capability_terminal_tests;
pub mod credential_planner;
pub mod data_url;
pub mod desktop_capability;
pub mod event_bus;
pub mod event_emitter;
pub mod events;
pub(crate) mod fire_gate;
pub mod formatter;
pub mod handlers;
pub mod mcp_provider;
pub mod mdns_broadcaster;
pub mod memory_monitor;
pub mod middleware;
pub mod model_override;
pub(crate) mod native_plugin;
pub mod origin_policy;
pub(crate) mod panel_project_context;
pub mod process_announce;
pub mod protocol;
mod provider_process;
pub mod pty;
pub mod router;
pub mod runtime_footer;
pub mod security;
pub mod server;
pub mod shutdown_forensics;
pub mod subagent_announce;
pub mod subagent_tree_relay;
pub mod subagents;
pub mod surface;
pub mod tls;
pub mod tool_display;

// Phase 4: Multi-Agent & Dispatcher
pub mod agent_binding;
pub mod agent_instance;
pub mod agent_lifecycle;
pub mod cancellation;
pub mod codex_token_refresher;
pub mod config;
pub mod execution_engine;
pub mod health_prober;
pub mod network_access;

pub(crate) fn resource_registration(
    id: crate::capability::descriptor::CapabilityId,
    schema: &serde_json::Value,
) -> crate::capability::provider_registry::ProviderRegistration {
    use crate::capability::descriptor::{
        CapabilityDescriptor, CapabilityKind, CapabilityRevision, SchemaRef,
    };
    use crate::capability::ownership::{LifetimeScope, OwnerRef};
    use crate::capability::provider::{
        ProviderHandle, ProviderId, ProviderLifecycle, ProviderTransport,
    };
    use crate::capability::provider_registry::ProviderRegistration;

    let provider_id = format!("{}/{}", id.namespace, id.name);
    ProviderRegistration::new(
        CapabilityDescriptor {
            id,
            kind: CapabilityKind::Resource,
            schema: SchemaRef {
                version: 1,
                fingerprint: channel_registry::binding::canonical_schema_fingerprint(schema),
            },
            revision: CapabilityRevision(0),
            lifetime: LifetimeScope::Runtime,
            owner: OwnerRef::Runtime,
            visibility: Default::default(),
            facets: Default::default(),
            services: Vec::new(),
            metadata: Default::default(),
        },
        ProviderHandle::new(ProviderLifecycle::ready(
            ProviderId::new(provider_id).expect("static Gateway resource provider id"),
            ProviderTransport::InProcess,
        )),
    )
}
pub mod session_manager;
pub mod session_model_pin;
pub mod session_projector;
pub mod session_snapshot;
pub mod session_store;
// loop_callback_adapter removed (depended on old OTAF agent_loop types)
pub mod capability_ui;
pub mod channel;
pub mod channel_approval;
pub mod channel_chunking;
pub mod channel_health_monitor;
pub mod channel_policy;
pub mod channel_registry;
pub mod coalescer;
pub mod continuation_lifecycle;
pub mod delivery_queue;
pub mod goal_budget;
pub mod hot_reload;
pub mod inbound_context;
pub mod inbound_router;
pub mod interfaces;
pub mod message_assembly;
pub mod pair_loop_guard;
pub mod pairing_store;
pub mod pipeline;
pub mod presence;
pub mod provider_factory;
pub mod reply_emitter;
pub mod routing_config;

pub mod agent_env;
pub mod busy_queue;
pub mod caller_identity;
pub mod context;
pub mod event_scope;
pub mod event_visibility;
pub mod execution_adapter;
pub mod i18n;
pub mod idempotency;
pub mod inter_agent_policy;
pub mod lane;
pub mod mcp_face;
pub mod media;
pub mod method_admin;
pub mod method_authz;
pub mod method_visibility;
pub mod openai_api;
pub mod projection_reconciler;
pub mod rate_limiter;
pub mod restart_backoff;
pub mod resume_coordinator;
pub mod state_version;
pub mod streaming;
pub mod telecom;
pub mod tools_invalidation;
pub mod trace_context;
pub mod trace_protocol;
pub mod trusted_proxy;
pub mod visibility;
pub mod voice;
pub mod webhook_receiver;
pub use event_bus::GatewayEventBus;
pub use event_emitter::{
    DynEventEmitter, EventEmitter, GatewayEventEmitter, NoOpEventEmitter, OutputMode, StreamEvent,
};
pub use mdns_broadcaster::MdnsBroadcaster;
pub use protocol::{JsonRpcError, JsonRpcRequest, JsonRpcResponse};
pub use router::AgentRouter;
pub use server::GatewayServer;
pub use tool_display::{
    format_tool_meta, format_tool_summary, get_tool_display, group_paths, ToolDisplay,
};

// Phase 4 exports
pub use agent_instance::{AgentInstance, AgentInstanceConfig, AgentRegistry, AgentState};
pub use config::GatewayConfig;
pub use execution_engine::{
    ExecutionEngine, ExecutionEngineConfig, RunRequest, RunStatus, SimpleExecutionEngine,
};
pub use session_manager::{SessionManager, SessionManagerConfig};
// EventEmittingCallback, ResponseChunkEmitter, UserQuestion removed (old OTAF types)
pub use channel::{
    Attachment, Channel, ChannelCapabilities, ChannelConfig, ChannelError, ChannelFactory,
    ChannelHealth, ChannelId, ChannelInfo, ChannelResult, ChannelStatus, ConversationId,
    HealthStatus, InboundMessage, MessageId, OutboundMessage, SendResult, UserId,
};
pub use channel_registry::{ChannelHealthSummary, ChannelRegistry, ChannelStatusSummary};
pub use event_bus::{TopicEvent, TopicFilter};
pub use events::GatewayEventFrame;
pub use execution_adapter::ExecutionAdapter;
pub use handlers::events::{
    handle_list as handle_events_list, handle_subscribe, handle_unsubscribe, SubscriptionManager,
};
pub use handlers::plugins::{
    decline_extension_manager, init_extension_manager, is_extension_manager_initialized,
};
pub use hot_reload::{
    ConfigEvent, ConfigWatcher, ConfigWatcherConfig, ConfigWatcherError, ReloadMode,
};
pub use inbound_context::{InboundContext, ReplyRoute};
pub use inbound_router::{
    ChannelConfig as RouterChannelConfig, DmPolicy, GroupPolicy, InboundMessageRouter, RoutingError,
};
pub use pairing_store::{PairingError, PairingRequest, PairingStore, SqlitePairingStore};
pub use presence::{PresenceEntry, PresenceTracker};
pub use provider_factory::{
    available_provider_from_env, can_create_provider_from_env, create_claude_provider_from_env,
    create_openai_provider_from_env, create_provider_registry_from_env, ProviderFactoryError,
};
pub use reply_emitter::{ReplyEmitter, ReplyEmitterConfig};
pub use routing_config::{DmScope, RoutingConfig};
pub use state_version::{StateVersion, StateVersionTracker};
pub use tools_invalidation::ToolsChangedSink;

pub use agent_env::{
    ActiveAgentEnv, AgentEnv, AgentEnvContext, AgentEnvError, AgentEnvFilter, AgentEnvStore,
    AgentEnvStoreConfig, CacheState, DEFAULT_AGENT,
};
pub use context::GatewayContext;
pub use inter_agent_policy::AgentToAgentPolicy;
pub use projection_reconciler::{ProjectionReconciler, ReconcileReport};
pub use resume_coordinator::{
    decline_global_resume_coordinator, global_resume_coordinator, set_global_resume_coordinator,
    ResumeCoordinator, ResumeRefusal, ResumeReport,
};
pub use webhook_receiver::{
    WebhookHandler, WebhookMount, WebhookMountTable, WebhookReceiver, WEBHOOK_ROUTE_PREFIX,
};

// Shared scanners for the source-level census pins in this directory.
#[cfg(test)]
mod source_census;

// The registered-RPC-method → role-classification census (round-5 ⑥).
#[cfg(test)]
mod method_census;

// Property-based tests
#[cfg(test)]
mod proptest_channel;
#[cfg(test)]
mod proptest_protocol;

// P1 data-isolation acceptance tests (spec §9) — the two end-to-end tests
// the branch is named for.
#[cfg(test)]
mod isolation_acceptance;

#[cfg(all(test, feature = "loom"))]
mod loom_concurrency;
