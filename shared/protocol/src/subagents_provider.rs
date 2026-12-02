//! Private, generation-bound protocol between the Core and the Subagents companion.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub const SUBAGENTS_PROVIDER_PROTOCOL: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GenerationId {
    pub core_instance: Uuid,
    pub sequence: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CallId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChildHandle(pub Uuid);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bootstrap {
    pub protocol: u16,
    pub generation: GenerationId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildIdentity {
    pub handle: ChildHandle,
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartChild {
    pub child: ChildIdentity,
    pub scope: ChildScope,
    pub input: String,
    pub settings: ExecutionSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChildScope {
    Run { session: String, run_id: String },
    Session { session: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutionSettings {
    pub max_turns: u32,
    pub timeout_ms: u64,
    pub model: ModelTarget,
    pub tools: Vec<ToolDefinition>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelTarget {
    pub provider: String,
    pub model: String,
    pub supports_streaming: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum CoreMessage {
    Bootstrap(Bootstrap),
    StartChild(StartChild),
    CancelChild(ChildHandle),
    HostDelta {
        call: CallId,
        delta: ModelDelta,
    },
    HostResult {
        call: CallId,
        result: Result<HostResult, ProviderFault>,
    },
    SetConcurrencyLimit {
        max_per_session: u32,
    },
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum ProviderMessage {
    Hello(Bootstrap),
    ChildState {
        child: ChildIdentity,
        phase: ChildPhase,
    },
    ChildTerminal(ChildTerminal),
    HostCall {
        call: CallId,
        child: ChildHandle,
        operation: HostOperation,
    },
    CancelHostCall(CallId),
    ShutdownAck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildPhase {
    Accepted,
    Running,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChildTerminal {
    pub generation: GenerationId,
    pub child: ChildIdentity,
    pub outcome: ChildOutcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum ChildOutcome {
    Completed { text: String, turns: u32 },
    Cancelled,
    Failed(ProviderFault),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", content = "message", rename_all = "snake_case")]
pub enum ProviderFault {
    Denied(String),
    Unavailable(String),
    InvalidRequest(String),
    AppendOutcomeUnknown(String),
    EffectOutcomeUnknown(String),
    Cancelled,
    DeadlineExceeded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum HostOperation {
    OpenScope,
    CloseScope,
    Attach {
        session: String,
    },
    ReadEvents {
        session: String,
        from: Option<u64>,
        to: Option<u64>,
    },
    AppendEvent {
        session: String,
        event: Value,
    },
    SplitSession {
        session: String,
    },
    Compact {
        session: String,
        head_seq: u64,
    },
    Model {
        request: Value,
    },
    Tool {
        session: String,
        name: String,
        input: Value,
    },
    Verify {
        session: String,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum HostResult {
    Ack,
    Attached {
        session: String,
        head_seq: u64,
    },
    Events(Vec<Value>),
    Appended {
        seq: u64,
    },
    Compacted {
        head_seq: u64,
    },
    Model {
        target: ModelTarget,
        response: Value,
    },
    Tool {
        outcome: Value,
    },
    Verified {
        accepted: bool,
        feedback: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum ModelDelta {
    Text(String),
    Reasoning(String),
    ToolArguments { id: String, fragment: String },
}
