use super::{project_for_agent, TransferAccess, TransferRow};
use crate::gateway::session_store::types::MessageRecord;
use crate::session::{
    events::{SessionEvent, SessionEventRecord},
    projection::row_id,
};

pub(super) fn prepare_history(
    originals: &[SessionEventRecord],
    access: &TransferAccess<'_>,
) -> Vec<TransferRow> {
    let rows = originals
        .iter()
        .filter_map(|source| {
            let (role, content) = match &source.event {
                SessionEvent::UserMessage {
                    content,
                    synthetic: false,
                    ..
                } => ("user", content),
                SessionEvent::AssistantMessage { content, .. } if !content.text.is_empty() => {
                    ("assistant", content)
                }
                _ => return None,
            };
            Some(MessageRecord {
                id: row_id(access.session_key, source.seq),
                role: role.into(),
                content: content.text.clone(),
                timestamp: source.created_at_ms,
                metadata: None,
                input_tokens: 0,
                output_tokens: 0,
                tool_call_id: None,
                tool_name: None,
            })
        })
        .collect::<Vec<_>>();
    project_for_agent(&rows, access)
}
