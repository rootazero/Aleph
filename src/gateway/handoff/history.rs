use super::{project_for_agent, TransferAccess, TransferRow};
use crate::gateway::session_store::types::MessageRecord;
use crate::session::{
    events::{EventSeq, RunHandoff, SessionEvent, SessionEventRecord},
    projection::row_id,
};
use anyhow::ensure;
use std::collections::HashSet;

const PAGE_SIZE: usize = 64;

struct Segment<'a> {
    revision: u64,
    agent: &'a str,
    sources: Vec<EventSeq>,
}

#[derive(Default)]
pub(super) struct Segments<'a>(Vec<Segment<'a>>);

impl<'a> Segments<'a> {
    pub(super) fn push(&mut self, seq: EventSeq, proof: &'a RunHandoff) -> anyhow::Result<()> {
        if let Some(last) = self.0.last_mut() {
            ensure!(
                last.sources.last().is_some_and(|&previous| previous < seq),
                "unordered handoff sources"
            );
            ensure!(proof.revision >= last.revision, "closed handoff revision");
            if last.revision == proof.revision {
                ensure!(last.agent == proof.agent_id, "conflicting handoff agent");
                last.sources.push(seq);
                return Ok(());
            }
        }
        self.0.push(Segment {
            revision: proof.revision,
            agent: &proof.agent_id,
            sources: vec![seq],
        });
        Ok(())
    }

    pub(super) fn agents(&self) -> HashSet<&'a str> {
        self.0.iter().map(|segment| segment.agent).collect()
    }

    pub(super) fn pages<'r>(
        &'r self,
        originals: &'r [SessionEventRecord],
    ) -> impl Iterator<Item = (&'a str, Vec<&'r SessionEventRecord>)> + 'r {
        self.0.iter().flat_map(move |segment| {
            segment.sources.chunks(PAGE_SIZE).map(move |page| {
                let rows = page
                    .iter()
                    .filter_map(|seq| {
                        let index = originals.binary_search_by_key(seq, |row| row.seq).ok()?;
                        Some(&originals[index])
                    })
                    .collect();
                (segment.agent, rows)
            })
        })
    }
}

pub(super) fn prepare_history(
    originals: &[&SessionEventRecord],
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
