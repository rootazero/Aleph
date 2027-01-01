use super::Message;
use aleph_protocol::workbench::{
    selection::{Selection, SelectionRange},
    ResourceKind,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::HashSet;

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

pub(super) struct Feedback {
    session: String,
    instance: String,
    counts: Counts,
}

// Panel sends [sheet, {document, trade}] through the existing opaque string binding.
#[derive(Deserialize)]
struct Grants(Option<String>, Sources);

#[derive(Deserialize)]
struct Sources {
    document: Option<String>,
    trade: Option<String>,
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
            Counts::Source { .. } => None,
        }
    }
}

pub(super) fn retain_authorized(messages: &mut [Message], previous: &str, current: &str) {
    // An opaque legacy grant can only be compared as a whole by the caller.
    let previous = serde_json::from_str::<Grants>(previous).ok();
    let current = serde_json::from_str::<Grants>(current).ok();
    for message in messages {
        if let Some(note) = &message.workspace_feedback {
            let old = previous.as_ref().and_then(|g| g.for_counts(note.counts));
            let new = current.as_ref().and_then(|g| g.for_counts(note.counts));
            if old.is_none() || old != new {
                message.workspace_feedback = None;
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
    serde_json::to_writer(std::io::Cursor::new(buffer.as_mut_slice()), &raw).ok()?;
    let selection = Selection::deserialize(raw).ok()?;
    let first = selection.items.first()?;
    if selection.items.len() > 8 || first.session_instance.trim().is_empty() {
        return None;
    }
    if selection.version == 3 {
        if selection.items.iter().any(|item| {
            item.key.session != first.key.session || item.session_instance != first.session_instance
        }) {
            return None;
        }
        let component = match &first.range {
            SelectionRange::Paragraph { .. } => "paragraph",
            SelectionRange::Time { .. } => "chart",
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
    pub(super) fn feedback(&self, session: &str, instance: Option<&str>) -> Option<Counts> {
        let feedback = self.workspace_feedback.as_ref()?;
        (self.role == "user" && feedback.session == session && feedback.instance == instance?)
            .then_some(feedback.counts)
    }
}
