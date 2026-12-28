//! # Aleph Protocol
//!
//! Pure type definitions for Aleph protocol communication.
//!
//! This crate contains only data types with no runtime dependencies,
//! making it suitable for use by any client implementation.
//!
//! ## Modules
//!
//! - [`jsonrpc`] - JSON-RPC 2.0 protocol types
//! - [`events`] - Streaming event types
//! - [`auth`] - Authentication and authorization types
//! - [`session_thread`] - Thread-continuity contract (`agent.run` request, attach snapshot)
//! - [`btw`] - The one `/btw` side-question resolver, shared by core and thin clients

pub mod a2a_provider;
pub mod artifact;
pub mod audit;
pub mod auth;
pub mod browser;
pub mod browser_live;
pub mod browser_workspace;
pub mod btw;
pub mod canvas;
pub mod capability;
pub mod capability_settings;
pub mod channel_pairing;
pub mod channels;
pub mod chat_actions;
pub mod chat_handoff;
pub mod chat_transcript;
pub mod clarification;
pub mod commands;
pub mod context_breakdown;
pub mod cron;
pub mod desktop_bridge;
pub mod desktop_capability;
pub mod devices;
pub mod dreaming;
pub mod events;
pub mod extension_usage;
pub mod file_change;
pub mod framing;
pub mod gateway_probe;
pub mod hook;
mod ids;
pub mod json_canvas;
pub mod jsonrpc;
pub mod loop_wakeups;
pub mod memory_graph;
pub mod memory_trace;
pub mod metrics;
pub mod native_credentials;
pub mod panel;
pub mod panel_shell;
pub mod panel_voice;
pub mod paths;
pub mod plan;
pub mod plugins;
pub mod pr_delegation;
pub mod projects;
pub mod provider_usage;
pub mod providers;
pub mod pty;
pub mod queue;
pub mod receipt;
pub mod resume;
pub mod scope;
pub mod search;
pub mod session_directory;
pub mod thinking;
pub use session_directory::{DirectoryState, SessionDirectory};
pub mod session_thread;
pub mod sessions;
pub mod spend;
pub mod subagent_tree;
pub mod subagents_provider;
pub mod subscription;
pub mod system_hello;
pub mod team_topic;
pub mod team_usage;
pub mod telecom_relay;
pub mod terminal_provider;
pub mod terminate;
pub mod thought;
pub mod tool_permissions;
pub mod trace_presentation;
pub mod trace_replay;
pub mod users;
pub mod voice_text;
pub mod workbench;
pub mod workspace;
pub mod workspace_tray;
pub mod worktrees;

// Re-export commonly used types at crate root
pub use auth::{GuestScope, IdentityContext, Role};
pub use clarification::{
    ClarificationAction, ClarificationActionParams, ClarificationActionResponse,
    ClarificationActionStatus, ClarificationAnswerInput, ClarificationInput,
    ClarificationResolveParams, ClarificationResolveResponse, PendingClarification,
    PendingListResponse,
};
pub use context_breakdown::{
    ContextBreakdown, LayerSizeView, MessageTokens, ToolOutputIngress, ToolOutputPage,
    ToolOutputSource, ToolSchemaSize, UsageTokens,
};
pub use events::{
    cache_hit_ratio, peer_message_is_renderable, AgentTraceEvent, AgentTraceSessionOutcome,
    AgentTraceState, AgentTraceTextKind, AgentTraceToolCallEnd, AgentTraceToolCallStart,
    AgentTraceToolResult, AgentTraceTurnMetrics, AgentTraceTurnOutcome, AskUserOption,
    AskUserQuestion, RunSummary, StreamEvent, TokenBreakdownView, ToolResult,
};
pub use file_change::{
    FileChange, FileChangeKind, Hunk, HunkLine, LineTag, Presentation, Unavailable,
    PRESENTATION_KEY,
};
pub use jsonrpc::{
    JsonRpcError, JsonRpcRequest, JsonRpcResponse, ToolCallContext, ToolCallParams, ToolCallResult,
};
pub use metrics::{
    AgentSlotUsage, BusyQueueMetrics, RunConcurrency, RunConcurrencyMetrics, SessionQueueDepth,
};
pub use panel::{
    PanelTabDescriptor, PanelTabKey, PanelTabStatus, PanelUiTrust, PANEL_UI_API_MAJOR,
};
/// The mDNS service type a Gateway advertises itself as on the local network.
/// The server's broadcaster and the desktop shell's discovery both use it.
pub const GATEWAY_MDNS_SERVICE: &str = "_aleph._tcp.local.";

pub use resume::{RefusedEntry, ResumeReceipt, ResumeStatus};
pub use session_thread::{
    AgentRunAccepted, AgentRunRequest, AgentRunStatusReport, AgentRunStatusRequest,
    DanglingCallView, LastRunDisposition, LastRunState, ModeRouteSnapshot, RunPhase,
    RunProgressView, SessionSnapshot,
};
pub use sessions::{OutcomeKind, OutcomeRef, SessionListRow, SessionOutcome};
pub use subagent_tree::{
    build_tree, NodeLifecycle, Rollup, SubagentNode, SubagentTreeEvent, TreeNode,
};
pub use subscription::{
    FieldPredicate, SubscriptionEntry, SubscriptionList, TopicCarveOut, TopicsRequest,
    STREAM_REASONING_TOPIC,
};
pub use trace_presentation::{
    present_agent_trace_event, present_agent_trace_event_with_labels_and_preset,
    present_agent_trace_event_with_preset, summarize_tool_input, summarize_tool_output,
    summarize_tool_result, AgentTracePresentation, AgentTracePresentationLabels,
    AgentTracePresentationOptions, AgentTracePresentationPreset, AgentTracePresentationStatus,
};
pub use trace_replay::{
    AgentTraceListCursor, AgentTraceListPage, AgentTraceListRow, AgentTraceReplay,
    AgentTraceReplayEntry, AgentTraceTaskSummary,
};

#[cfg(test)]
#[test]
fn panel_voice_limits_and_error_wire_contract() {
    use crate::panel_voice::{
        VoiceErrorKind, MAX_PCM_BYTES, MAX_UTTERANCE_SAMPLES, SAMPLE_RATE_HZ, VOICE_TAB_ID,
    };
    assert_eq!(
        (
            MAX_UTTERANCE_SAMPLES,
            MAX_PCM_BYTES,
            SAMPLE_RATE_HZ,
            VOICE_TAB_ID
        ),
        (320_000, 640_000, 16_000, "voice")
    );
    for (kind, wire) in [
        (VoiceErrorKind::InvalidAudio, "invalid_audio"),
        (VoiceErrorKind::NoSpeech, "no_speech"),
        (VoiceErrorKind::TooLarge, "too_large"),
        (VoiceErrorKind::NotConfigured, "not_configured"),
        (VoiceErrorKind::OfflineUnavailable, "offline_unavailable"),
        (VoiceErrorKind::UnsupportedLanguage, "unsupported_language"),
        (VoiceErrorKind::PermissionDenied, "permission_denied"),
        (VoiceErrorKind::ProviderFailed, "provider_failed"),
        (VoiceErrorKind::UnsupportedOutput, "unsupported_output"),
        (VoiceErrorKind::CaptureUnavailable, "capture_unavailable"),
        (VoiceErrorKind::Cancelled, "cancelled"),
    ] {
        let value = serde_json::Value::String(wire.into());
        assert_eq!(serde_json::to_value(kind).unwrap(), value);
        assert_eq!(
            serde_json::from_value::<VoiceErrorKind>(value).unwrap(),
            kind
        );
    }
}
