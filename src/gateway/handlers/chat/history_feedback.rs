use crate::gateway::session_store::types::MessageRecord;
use crate::session::events::{SessionEvent, SessionEventRecord, WORKSPACE_FEEDBACK_BLOCK};
use crate::session::projection::parse_source_seq;
use crate::workbench::Store;
use aleph_protocol::workbench::selection::Selection;
use serde::Deserialize;
use std::collections::HashMap;

// Independent of the transcript limit, which legacy history may omit.
pub(in crate::gateway::handlers) const MAX_HISTORY_FEEDBACK_BYTES: usize = 256 * 1024;

// Only the blocking research read needs owned selections. Legacy rows borrow the snapshot.
pub(in crate::gateway::handlers) type HistoryCandidate<'a> = (usize, &'a serde_json::Value, usize);

pub(super) fn history_feedback<'a>(
    events: &'a [SessionEventRecord],
    page: &[MessageRecord],
    owner: &str,
    session: &str,
    instance: &str,
    shared: bool,
    admits: impl Fn(&Selection) -> bool,
) -> Vec<HistoryCandidate<'a>> {
    let mut rows = HashMap::new();
    for (index, row) in page.iter().enumerate() {
        let Some(seq) = parse_source_seq(&row.id, session) else {
            continue;
        };
        // Reject noncanonical numeric aliases accepted by the legacy parser.
        if row.role == "user" && row.id.len() == session.len() + 1 + seq.to_string().len() {
            rows.entry(seq)
                .and_modify(|index| *index = None)
                .or_insert(Some(index));
        }
    }
    let mut scratch = Vec::new();
    let mut picks = Vec::new();
    // Even an unpaginated legacy request may only send one full scrollback page's
    // worth of raw evidence to the worker. This never limits v1-v3 candidates.
    let mut research_bytes = super::SCROLLBACK_MAX_ROWS * Store::MAX_SELECTION_BYTES;
    // Removing the row on first use bounds candidates to one size-limited marker per page row.
    for record in events.iter().rev() {
        if rows.is_empty() {
            break;
        }
        let Some(Some(index)) = rows.remove(&record.seq) else {
            continue;
        };
        let SessionEvent::UserMessage {
            content,
            author_user_id,
            synthetic: false,
            ..
        } = &record.event
        else {
            continue;
        };
        let stamp = page[index]
            .metadata
            .as_ref()
            .and_then(|meta| meta.get("author_user_id"));
        match (author_user_id, stamp) {
            (Some(author), Some(id)) if shared && author == owner && id.as_str() == Some(owner) => {
            }
            // Only an explicitly personal scope can adopt this row at disclosure.
            (None, None) if !shared => {}
            _ => continue,
        }
        let mut markers = content.blocks.iter().filter(|block| {
            block.get("type").and_then(|value| value.as_str()) == Some(WORKSPACE_FEEDBACK_BLOCK)
        });
        let Some(marker) = markers.next().and_then(|block| block.as_object()) else {
            continue;
        };
        if markers.next().is_some() || marker.len() != 2 {
            continue;
        }
        let Some(raw) = marker.get("selection") else {
            continue;
        };
        // Bound the raw marker before deserializing owned locator strings. Strict
        // protocol decoding preserves every field and its canonical wire encoding.
        scratch.resize(Store::MAX_SELECTION_BYTES, 0u8);
        let mut writer = std::io::Cursor::new(scratch.as_mut_slice());
        if serde_json::to_writer(&mut writer, raw).is_err() {
            continue;
        }
        let size = writer.position() as usize;
        let bytes = size + br#","workspace_feedback":"#.len();
        let Ok(selection) = Selection::deserialize(raw) else {
            continue;
        };
        // The final disclosure guard rechecks research evidence against the live store.
        if !matches!(selection.version, 1..=4)
            || !admits(&selection)
            || Store::validate_selection_locators(session, instance, &selection).is_err()
            || selection.items.iter().any(|item| item.revision.0 == 0)
        {
            continue;
        }
        if selection.version == 4 {
            let Some(left) = research_bytes.checked_sub(size) else {
                continue;
            };
            research_bytes = left;
        }
        picks.push((index, raw, bytes));
    }
    picks
}

// Keep original positions for research matches. Only authorized rows consume wire bytes.
pub(in crate::gateway::handlers) fn budgeted_feedback<'a>(
    picks: Vec<HistoryCandidate<'a>>,
    allowed: impl Fn(usize, &Selection) -> bool + 'a,
) -> impl Iterator<Item = (usize, Selection, usize)> + 'a {
    let mut remaining = MAX_HISTORY_FEEDBACK_BYTES;
    picks
        .into_iter()
        .enumerate()
        .filter_map(move |(position, (index, raw, bytes))| {
            let left = remaining.checked_sub(bytes)?;
            let selection = Selection::deserialize(raw).ok()?;
            if !allowed(position, &selection) {
                return None;
            }
            remaining = left;
            Some((index, selection, bytes))
        })
}

#[cfg(test)]
mod tests;
