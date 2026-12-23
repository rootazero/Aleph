use crate::gateway::session_store::types::MessageRecord;
use crate::session::events::{EventSeq, SessionEvent, SessionEventRecord};
use crate::session::projection::{parse_source_seq, row_id};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TransferRow {
    pub id: String,
    pub author: String,
    pub text: String,
}

/// Both retained variants carry the verified original author, never the recipient.
pub(crate) enum TransferDecision<'a> {
    Share(&'a str),
    Restricted(&'a str),
    Omit,
}

/// Core resolves the source in this chat and checks the sender's sharing rights,
/// visibility and current target permissions against the original event on each read.
pub(crate) struct TransferAccess<'a> {
    pub session_key: &'a str,
    pub target_agent: &'a str,
    pub source: &'a dyn Fn(&str, EventSeq) -> Option<&'a SessionEventRecord>,
    pub decide: &'a dyn Fn(&str, &SessionEventRecord) -> TransferDecision<'a>,
}

/// Preserve the store's oldest-first order, including identical consecutive turns.
pub(crate) fn project_for_agent(
    rows: &[MessageRecord],
    access: &TransferAccess<'_>,
) -> Vec<TransferRow> {
    if access.session_key.trim().is_empty()
        || access.target_agent.trim().is_empty()
        || crate::research::is_private_session(access.session_key)
    {
        return Vec::new();
    }
    rows.iter()
        .filter_map(|row| {
            if row.tool_call_id.is_some() || row.tool_name.is_some() {
                return None;
            }
            let seq = parse_source_seq(&row.id, access.session_key)?;
            let source = (access.source)(access.session_key, seq)?;
            if source.seq != seq || row.id != row_id(access.session_key, seq) {
                return None;
            }
            let (content, user_id) = match (&source.event, row.role.as_str()) {
                (
                    SessionEvent::UserMessage {
                        synthetic: false,
                        content,
                        author_user_id,
                        ..
                    },
                    "user",
                ) => (content, author_user_id.as_deref()),
                (SessionEvent::AssistantMessage { content, .. }, "assistant") => (content, None),
                _ => return None,
            };
            if content.text != row.content {
                return None;
            }
            let (author, text) = match (access.decide)(access.target_agent, source) {
                TransferDecision::Share(author) if !content.text.is_empty() => {
                    (author, content.text.as_str())
                }
                TransferDecision::Restricted(author) => (author, "[内容受限]"),
                _ => return None,
            };
            if author.trim().is_empty() || user_id.is_some_and(|id| id != author) {
                return None;
            }
            Some(TransferRow {
                id: row.id.clone(),
                author: author.into(),
                text: text.into(),
            })
        })
        .collect()
}
