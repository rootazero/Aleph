use super::{ChatState, History, Message};
use aleph_protocol::workbench::{
    selection::{Selection, SelectionRange},
    ResourceKind,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Serialize)]
#[serde(untagged)]
pub(super) enum Counts {
    Sheet {
        ranges: usize,
        cells: usize,
    },
    Source {
        component: &'static str,
        ranges: usize,
    },
}

#[derive(Clone)]
pub(super) struct Feedback {
    session: String,
    instance: String,
    counts: Counts,
}

// Panel sends [sheet, {document, trade, research}] through the existing opaque string binding.
#[derive(Deserialize)]
struct Grants(Option<String>, Sources);

#[derive(Deserialize)]
struct Sources {
    document: Option<String>,
    trade: Option<String>,
    research: Option<String>,
}

impl Grants {
    fn for_counts(&self, counts: Counts) -> Option<&str> {
        match counts {
            Counts::Sheet { .. } => self.0.as_deref(),
            Counts::Source {
                component: "paragraph",
                ..
            } => self.1.document.as_deref(),
            Counts::Source {
                component: "chart", ..
            } => self.1.trade.as_deref(),
            Counts::Source {
                component: "evidence",
                ..
            } => self
                .1
                .research
                .as_deref()
                .filter(|grant| !grant.trim().is_empty()),
            Counts::Source { .. } => None,
        }
    }
}

pub(super) fn retain_authorized(messages: &mut [Message], previous: &str, current: &str) {
    // An opaque legacy grant can only be compared as a whole by the caller.
    let previous = serde_json::from_str::<Grants>(previous).ok();
    let current = serde_json::from_str::<Grants>(current).ok();
    retain_matching(messages, previous.as_ref(), current.as_ref());
}

fn retain_matching(messages: &mut [Message], read: Option<&Grants>, current: Option<&Grants>) {
    for message in messages {
        if let Some(note) = &message.workspace_feedback {
            let old = read.and_then(|g| g.for_counts(note.counts));
            let new = current.and_then(|g| g.for_counts(note.counts));
            if old.is_none() || old != new {
                message.workspace_feedback = None;
            }
        }
    }
}

impl ChatState {
    pub(super) fn reconcile_feedback(&self, history: &mut History) {
        let Some(read) = history.feedback_read_grant.as_deref() else {
            // Legacy readers never requested v4 authorization.
            for message in &mut history.messages {
                if matches!(
                    message.workspace_feedback.as_ref().map(|note| note.counts),
                    Some(Counts::Source {
                        component: "evidence",
                        ..
                    })
                ) {
                    message.workspace_feedback = None;
                }
            }
            return;
        };
        let read = serde_json::from_str::<Grants>(read).ok();
        let current = serde_json::from_str::<Grants>(&self.feedback_grant).ok();
        retain_matching(&mut history.messages, read.as_ref(), current.as_ref());
        let (Some(read), Some(current), Some(instance)) =
            (read, current, self.answer_scope.instance())
        else {
            return;
        };
        if self.needs_latest
            || history.session_instance.as_deref() != Some(instance)
            || history.feedback_read_grant.as_deref() == Some(&self.feedback_grant)
        {
            return;
        }
        // Only a stale source can turn a filtered absence into an unknown value.
        let mut retained = HashMap::new();
        for cached in &self.committed {
            let Some(counts) = cached.feedback(&self.session, Some(instance)) else {
                continue;
            };
            if current.for_counts(counts).is_some()
                && current.for_counts(counts) != read.for_counts(counts)
            {
                if let Some(id) = cached.message_id.as_deref() {
                    retained.insert(id, cached);
                }
            }
        }
        for incoming in &mut history.messages {
            if let Some(cached) = incoming
                .message_id
                .as_deref()
                .and_then(|id| retained.get(id))
            {
                if incoming.workspace_feedback.is_none() && incoming.same_feedback_message(cached) {
                    incoming.workspace_feedback = cached.workspace_feedback.clone();
                }
            }
        }
    }
}

// Match Store::validate_selection_locators without retaining or resolving locators.
pub(super) fn optional<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Feedback>, D::Error> {
    let raw = Value::deserialize(d)?;
    Ok(summarize(raw))
}

fn summarize(raw: Value) -> Option<Feedback> {
    let mut buffer = vec![0; 32 * 1024];
    let mut writer = std::io::Cursor::new(buffer.as_mut_slice());
    serde_json::to_writer(&mut writer, &raw).ok()?;
    let size = writer.position() as usize;
    let selection = Selection::deserialize(raw).ok()?;
    if selection.version == 4 {
        // Core escapes each angle bracket as a six-byte JSON Unicode escape.
        let brackets = buffer[..size]
            .iter()
            .filter(|&&byte| matches!(byte, b'<' | b'>'))
            .count();
        if size + brackets * 5 > buffer.len() {
            return None;
        }
    }
    let first = selection.items.first()?;
    if selection.items.len() > 8 || first.session_instance.trim().is_empty() {
        return None;
    }
    if matches!(selection.version, 3 | 4) {
        if selection.items.iter().any(|item| {
            item.key.session != first.key.session || item.session_instance != first.session_instance
        }) {
            return None;
        }
        let component = match &first.range {
            SelectionRange::Paragraph { .. } => "paragraph",
            SelectionRange::Time { .. } => "chart",
            SelectionRange::Evidence { .. } => "evidence",
            _ => return None,
        };
        return Some(Feedback {
            session: first.key.session.clone(),
            instance: first.session_instance.clone(),
            counts: Counts::Source {
                component,
                ranges: selection.items.len(),
            },
        });
    }
    if selection.version != 1 {
        return None;
    }
    let mut cells = 0usize;
    for item in &selection.items {
        if item.key.kind != ResourceKind::Sheet
            || item.key.session != first.key.session
            || item.session_instance != first.session_instance
            || item.key.id.trim().is_empty()
            || item.revision.0 == 0
        {
            return None;
        }
        let SelectionRange::Cells(range) = &item.range else {
            return None;
        };
        cells = cells.checked_add(range.rows.len().checked_mul(range.columns.len())?)?;
        if cells > 256 {
            return None;
        }
        for axis in [&range.rows, &range.columns] {
            let mut seen = HashSet::new();
            if axis.is_empty()
                || axis
                    .iter()
                    .any(|id| id.trim().is_empty() || !seen.insert(id))
            {
                return None;
            }
        }
    }
    Some(Feedback {
        session: first.key.session.clone(),
        instance: first.session_instance.clone(),
        counts: Counts::Sheet {
            ranges: selection.items.len(),
            cells,
        },
    })
}

impl Message {
    pub(super) fn same_feedback_message(&self, other: &Message) -> bool {
        self.role == "user"
            && other.role == self.role
            && self
                .message_id
                .as_ref()
                .is_some_and(|id| !id.trim().is_empty())
            && self.message_id == other.message_id
            && self.content == other.content
            && self.run_id == other.run_id
    }

    pub(super) fn feedback(&self, session: &str, instance: Option<&str>) -> Option<Counts> {
        let feedback = self.workspace_feedback.as_ref()?;
        (self.role == "user" && feedback.session == session && feedback.instance == instance?)
            .then_some(feedback.counts)
    }
}

#[test]
fn workspace_feedback_v4_requires_valid_protocol_shape() {
    let raw = serde_json::json!({"version":4,"items":[{
        "key":{"kind":"research","session":"room","id":"study"},
        "revision":"7","session_instance":"live","component":"evidence",
        "range":{"type":"evidence","run_id":"run","source_id":"source-2","digest":"a".repeat(64)}
    }]});
    assert!(Selection::deserialize(raw.clone()).is_ok());
    assert!(summarize(raw.clone()).is_some());
    let mut oversized = raw.clone();
    oversized["items"][0]["range"]["source_id"] = serde_json::json!("<".repeat(6000));
    assert!(summarize(oversized).is_none());
    let mut invalid = raw;
    invalid["items"][0]["range"]["title"] = serde_json::json!("private");
    assert!(summarize(invalid).is_none());
}
