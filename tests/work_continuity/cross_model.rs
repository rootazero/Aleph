use alephcore::gateway::telecom::PersistedTelecomMarker;
use alephcore::routing::session_key::SessionKey;
use alephcore::session::{
    events::{
        now_ms, Durability, MessageContent, RunEnvelopeSnapshot, RunOutcome, SessionEvent,
        ToolOutput, TurnId, TurnTrigger,
    },
    SessionEventStore,
};
use serde_json::json;

pub const OPUS: &str = "claude-opus-4-7";
pub const SONNET: &str = "claude-sonnet-4-5";
pub const OPENAI: (&str, &str) = ("openai", "aleph-test-model");
pub const UNPUBLISHED: (&str, &str) = ("unpublished", "aleph-test-model");

/// The prior turn's tool call has a matching result, so the prompt keeps it.
/// Only the last bound model of the interrupted run governs replay.
pub async fn seed(
    store: &dyn SessionEventStore,
    sid: &SessionKey,
    provider: &str,
    source: &str,
    (target_provider, target_model): (&str, &str),
    thinking: Option<&str>,
) {
    let at = now_ms();
    let turn_id = TurnId::new_v4();
    let start = |id: &str| SessionEvent::RunStarted {
        run_id: id.into(),
        at,
        project_root: None,
        workspace_evidence: None,
        envelope: Some(RunEnvelopeSnapshot {
            model_provider: Some(provider.into()),
            model: Some(source.into()),
            think_level: Some("high".into()),
            ..Default::default()
        }),
        telecom_provenance: PersistedTelecomMarker::Ordinary,
    };
    let mut events = vec![
        SessionEvent::TurnStarted {
            turn_id,
            trigger: TurnTrigger::UserMessage,
            at,
        },
        start("prior"),
        SessionEvent::AssistantMessage {
            turn_id,
            at,
            usage: None,
            model: Some(source.into()),
            model_provider: Some(provider.into()),
            model_generation: None,
            content: MessageContent {
                text: "visible".into(),
                blocks: vec![json!({"type":"tool_use","id":"lookup","name":"lookup","input":{}})],
                thinking: thinking.map(str::to_owned),
                thinking_signature: None,
            },
        },
        SessionEvent::ToolCallRequested {
            turn_id,
            call_id: "lookup".into(),
            name: "lookup".into(),
            input: json!({}),
            identity: None,
            at,
        },
        SessionEvent::ToolResult {
            turn_id,
            call_id: "lookup".into(),
            output: ToolOutput {
                value: json!("done"),
                metadata: Default::default(),
            },
            at,
        },
        SessionEvent::RunFinished {
            run_id: "prior".into(),
            outcome: RunOutcome::Completed,
            at,
        },
        SessionEvent::TurnStarted {
            turn_id: TurnId::new_v4(),
            trigger: TurnTrigger::UserMessage,
            at,
        },
        start("interrupted"),
    ];
    events.push(SessionEvent::RunModelBound {
        target: events.len() as u64,
        run_id: "interrupted".into(),
        provider: target_provider.into(),
        model: Some(target_model.into()),
    });
    let batch: Vec<_> = events.into_iter().map(|event| (event, at)).collect();
    store
        .append_batch(sid, 1, &batch, None, Durability::Barrier)
        .await
        .unwrap();
}
