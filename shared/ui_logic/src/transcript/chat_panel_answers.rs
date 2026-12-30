//! Answer snapshots have their own revision stream, independent of text and tools.

use super::{ChatState, History, LiveRun, Message, Patch, Row};
use aleph_protocol::workbench::answer::PresentedAnswer;
use serde::{de::DeserializeOwned, Deserialize, Deserializer};
use serde_json::Value;

// An unsupported extension must not make a whole history page unreadable.
pub(super) fn optional<'de, T: DeserializeOwned, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).ok())
}

#[derive(Default)]
pub(super) enum AnswerScope {
    #[default]
    Unknown,
    Authorized(String),
    Unavailable,
}

impl AnswerScope {
    pub(super) fn instance(&self) -> Option<&str> {
        match self {
            Self::Authorized(instance) => Some(instance),
            _ => None,
        }
    }
}

pub(super) fn key(answer: &PresentedAnswer) -> String {
    // The event sequence is assigned only on commit. Keep the live key across that transition.
    format!(
        "answer/{}",
        serde_json::json!([answer.session_instance, answer.run_id, answer.block.id])
    )
}

impl Message {
    pub(super) fn stamped_answer(
        &self,
        session: &str,
        instance: Option<&str>,
    ) -> Option<(&PresentedAnswer, u64)> {
        let source_seq = self.source_seq?;
        let answer = self.answer.as_deref()?;
        (self.role == "assistant"
            && self.run_id.as_ref() == Some(&answer.run_id)
            && instance == Some(answer.session_instance.as_str())
            && answer.block.complete
            && answer.is_valid_for(session))
        .then_some((answer, source_seq))
    }

    pub(super) fn answer_row(&self, session: &str, instance: Option<&str>) -> Option<Row> {
        let (answer, source_seq) = self.stamped_answer(session, instance)?;
        Some(Row::Answer {
            key: key(answer),
            answer: Box::new(answer.clone()),
            source_seq: Some(source_seq.to_string()),
        })
    }
}

#[derive(Default)]
pub(super) enum LiveAnswer {
    #[default]
    Empty,
    Waiting {
        answer: Box<PresentedAnswer>,
        position: usize,
    },
    Visible {
        key: String,
        answer: Box<PresentedAnswer>,
        position: usize,
    },
    Closed,
}

impl LiveAnswer {
    pub(super) fn row(&self) -> Option<Row> {
        match self {
            Self::Visible { key, answer, .. } => Some(Row::Answer {
                key: key.clone(),
                answer: answer.clone(),
                source_seq: None,
            }),
            _ => None,
        }
    }

    pub(super) fn close(&mut self, patch: &mut Patch) {
        if let Self::Visible { key, .. } = self {
            patch.remove.push(key.clone());
            patch.upsert.retain(|row| row.key() != key);
            patch.append_order.retain(|id| id != key);
        }
        *self = Self::Closed;
    }
}

impl LiveRun {
    fn show_answer(&mut self, answer: Box<PresentedAnswer>) {
        self.answer = LiveAnswer::Visible {
            key: key(&answer),
            answer,
            position: self.fold.iter().count(),
        };
    }

    pub(super) fn accept_answer(
        &mut self,
        scope: &AnswerScope,
        next: Box<PresentedAnswer>,
        patch: &mut Patch,
    ) {
        let previous = match &mut self.answer {
            LiveAnswer::Closed => return,
            LiveAnswer::Waiting { answer, .. } | LiveAnswer::Visible { answer, .. } => Some(answer),
            LiveAnswer::Empty => None,
        };
        if let Some(previous) = previous {
            if previous.session_instance != next.session_instance
                || previous.block.id != next.block.id
                || previous.block.complete
                || previous.revision.0 >= next.revision.0
            {
                return;
            }
            *previous = next;
            if let Some(row) = self.answer.row() {
                patch.update(row);
            }
            return;
        }
        match scope {
            AnswerScope::Unknown => {
                self.answer = LiveAnswer::Waiting {
                    answer: next,
                    position: self.fold.iter().count(),
                };
                patch.request_answer_history = Some(true);
            }
            AnswerScope::Authorized(instance) if *instance == next.session_instance => {
                self.show_answer(next);
                if let Some(row) = self.answer.row() {
                    patch.insert(row);
                }
            }
            _ => {}
        }
    }
}

impl ChatState {
    pub(super) fn bind_answer_history(&mut self, history: &History) {
        let instance = history
            .session_instance
            .as_deref()
            .filter(|id| !id.trim().is_empty());
        if self.answer_scope.instance() != instance && self.scrollback.is_some() {
            self.needs_latest = true;
        }
        for run in &mut self.sealed {
            run.answer = LiveAnswer::Closed;
        }
        if let Some(run) = &mut self.live {
            // A token can stale the status read without changing either owner.
            // Only the still-live local run may use that matching response.
            let active = history.active_run.as_ref() == Some(&run.id);
            let same_instance = instance.is_some() && instance == self.answer_scope.instance();
            // An idle read may precede registration. Only fresh evidence of a
            // different owner can displace an authorized run before its first frame.
            let displaced = !history.live_status_stale && history.active_run.is_some() && !active;
            run.answer = match std::mem::take(&mut run.answer) {
                LiveAnswer::Waiting { answer, position }
                    if active && instance == Some(&answer.session_instance) =>
                {
                    LiveAnswer::Visible {
                        key: key(&answer),
                        answer,
                        position,
                    }
                }
                LiveAnswer::Visible {
                    key,
                    answer,
                    position,
                } if active && instance == Some(&answer.session_instance) => LiveAnswer::Visible {
                    key,
                    answer,
                    position,
                },
                LiveAnswer::Empty if same_instance && !displaced => LiveAnswer::Empty,
                LiveAnswer::Empty
                    if active
                        && instance.is_some()
                        && matches!(self.answer_scope, AnswerScope::Unknown) =>
                {
                    LiveAnswer::Empty
                }
                _ => LiveAnswer::Closed,
            };
        }
        // A stale status can confirm a waiting snapshot for the exact live run,
        // but cannot grant a new instance to unrelated or future admissions.
        if history.live_status_stale && instance.is_some() {
            if self.answer_scope.instance().is_some() && self.answer_scope.instance() != instance {
                self.answer_scope = AnswerScope::Unavailable;
            }
            return;
        }
        self.answer_scope = instance.map_or(AnswerScope::Unavailable, |id| {
            AnswerScope::Authorized(id.to_owned())
        });
    }
}
