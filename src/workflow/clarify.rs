//! Shared types for the workflow `clarify` step — a step that pauses the run,
//! asks the user a structured question through their channel, and resumes the
//! DAG once they answer.
//!
//! This module is the single source of truth shared by the three layers that
//! touch a clarify step:
//! - the **compiler** ([`crate::workflow::compile`]) stamps a [`ClarifyTaskMeta`]
//!   into the materialised `coord_task`'s metadata, owned by [`CLARIFY_OWNER`];
//! - the **dispatcher** ([`crate::teams::dispatcher`]) detects the task via
//!   [`is_clarify_task`], delivers the question, and parks the task in `Paused`;
//! - the **inbound router** ([`crate::gateway::inbound_router`]) resolves the
//!   user's reply by completing the parked task with their answer.
//!
//! The `coord_task` row itself is the durable awaiting record: the question,
//! choices and originating channel all live in its metadata, so a clarify step
//! survives a process restart with no in-memory state to reconstruct (R10 —
//! no new scheduler, no new persistence layer; reuse the task table).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clarification::{ClarificationOption, ClarificationRequest};
use crate::tasks::coordination::{
    ClaimedTask, CoordTask, CoordTaskStatus, CoordTaskStore, CoordTaskUpdate, TaskMetadataUpdate,
    TaskScope,
};
use crate::workflow::control::UNKNOWN;
use serde_json::json;

/// Sentinel `coord_task.owner` for clarify steps. Never a real team member —
/// the dispatcher branches on [`is_clarify_task`] before owner resolution, so a
/// clarify task is never routed to an agent. Giving it an owner only satisfies
/// the scheduler's "has an owner" selection predicate.
pub const CLARIFY_OWNER: &str = "__clarify__";

/// Metadata key under which [`ClarifyTaskMeta`] is stored on a `coord_task`.
pub const CLARIFY_META_KEY: &str = "clarify";

/// Metadata key stamped (epoch seconds) TOGETHER with the `Paused` park, i.e.
/// BEFORE channel delivery. Its presence on a Paused clarify task means "the
/// dispatcher parked this but delivery has not been confirmed". The legacy
/// team janitor requeues stale parks. Session workflows fence them as unknown
/// until the user accepts the risk of sending the question twice.
/// Replaced by [`CLARIFY_DELIVERED_AT_KEY`] once the send succeeds. A clarify
/// task manually paused by an operator carries NEITHER key and is never
/// touched by the janitor.
pub const CLARIFY_DELIVERY_PENDING_KEY: &str = "clarify_delivery_pending";

/// Metadata key stamped (epoch seconds) after the question was successfully
/// delivered to the originating channel. The inbound router only consumes a
/// session reply as the clarify answer when this key is present — a question
/// that was never asked must never eat the user's next message.
pub const CLARIFY_DELIVERED_AT_KEY: &str = "clarify_delivered_at";

/// Read the park-time delivery-pending stamp, if any (epoch seconds).
#[must_use]
pub fn clarify_delivery_pending_at(metadata: &Value) -> Option<u64> {
    metadata.get(CLARIFY_DELIVERY_PENDING_KEY)?.as_u64()
}

/// Whether the clarify question was confirmed delivered to the channel.
#[must_use]
pub fn clarify_delivered(metadata: &Value) -> bool {
    metadata.get(CLARIFY_DELIVERED_AT_KEY).is_some()
}

/// *When* the clarify question was confirmed delivered (epoch seconds).
///
/// The stamp [`clarify_delivered`] reads as a boolean, read as the number it
/// is. This is the ordering key for "which parked question does an incoming
/// reply answer": the one the user saw LAST. Creation order cannot answer
/// that — `created_at` is epoch *seconds*, so two clarify steps materialised
/// in one `materialize` call tie, and the delivery order is the dispatcher's,
/// not the DAG's. Returns `None` for a row parked by a pre-marker daemon
/// version (still answerable — it just sorts oldest) and for a
/// present-but-non-numeric stamp.
#[must_use]
pub fn clarify_delivered_at(metadata: &Value) -> Option<u64> {
    metadata.get(CLARIFY_DELIVERED_AT_KEY)?.as_u64()
}

pub(crate) const DELIVERY_TIMEOUT_SECS: u64 = 30;

/// Only a confirmed session workflow claim can consume free-form user input.
pub(crate) fn awaiting_reply(task: &CoordTask) -> bool {
    matches!(task.scope, TaskScope::Workflow { .. })
        && task.status == CoordTaskStatus::Paused
        && task.claim_id.is_some()
        && task.metadata[UNKNOWN].is_null()
        && task.metadata[CLARIFY_DELIVERY_PENDING_KEY].is_null()
        && clarify_delivered_at(&task.metadata).is_some()
}

pub(crate) fn unconfirmed(claim: &ClaimedTask) -> CoordTaskUpdate {
    CoordTaskUpdate {
        status: Some(CoordTaskStatus::Paused),
        result: Some("Clarification delivery unknown. Verify the channel and explicitly accept duplicate risk before retrying.".into()),
        metadata: Some(TaskMetadataUpdate(json!({
            CLARIFY_DELIVERY_PENDING_KEY: null,
            CLARIFY_DELIVERED_AT_KEY: null,
            UNKNOWN: claim.claim_id().as_str(),
        }))),
        ..Default::default()
    }
}

pub(crate) enum Delivery {
    Confirmed,
    Unconfirmed,
    Stale,
}

/// Keep retry authority in the workflow claim. Neither transport path may put
/// this question in a separate durable queue that can outlive cancellation.
pub(crate) async fn send(
    store: &dyn CoordTaskStore,
    claim: &ClaimedTask,
    channels: &crate::gateway::channel_registry::ChannelRegistry,
    channel: &crate::gateway::channel::ChannelId,
    message: crate::gateway::channel::OutboundMessage,
) -> crate::error::Result<Delivery> {
    send_if(channels, channel, message, async {
        let current = store.get_task(&claim.id).await?;
        Ok(current.is_some_and(|task| {
            task.scope == claim.scope
                && task.status == CoordTaskStatus::Paused
                && task.claim_id.as_ref() == Some(claim.claim_id())
                && task.metadata == claim.metadata
                && clarify_delivery_pending_at(&task.metadata).is_some()
        }))
    })
    .await
}

/// Both workflow outputs must retain their own durable retry authority.
pub(super) async fn send_if(
    channels: &crate::gateway::channel_registry::ChannelRegistry,
    channel: &crate::gateway::channel::ChannelId,
    message: crate::gateway::channel::OutboundMessage,
    current: impl std::future::Future<Output = crate::error::Result<bool>>,
) -> crate::error::Result<Delivery> {
    use crate::gateway::{
        channel::ChannelError,
        channel_registry::{binding::ChannelBindingError, AttemptKind, BoundSendMode},
    };
    let attempt = async {
        let captured = channels.capture_bound_channel(channel).await;
        if !current.await? {
            return Ok(Delivery::Stale);
        }
        let result = match captured {
            Ok(bound) => {
                channels
                    .send_bound_reported(channel, bound, message, BoundSendMode::Settlement)
                    .await
                    .result
            }
            Err(ChannelBindingError::UnboundLegacy) => {
                channels
                    .send_attempt(channel, &message, AttemptKind::Fresh)
                    .await
                    .result
            }
            Err(error) => Err(ChannelError::NotConnected(error.to_string())),
        };
        match result {
            Ok(_) => Ok(Delivery::Confirmed),
            Err(error) => {
                tracing::warn!(%error, "Workflow channel delivery unconfirmed");
                Ok(Delivery::Unconfirmed)
            }
        }
    };
    tokio::time::timeout(
        std::time::Duration::from_secs(DELIVERY_TIMEOUT_SECS),
        attempt,
    )
    .await
    .unwrap_or(Ok(Delivery::Unconfirmed))
}

/// The originating channel address captured when a workflow run starts, threaded
/// into each clarify step so the dispatcher knows where to push the question and
/// the inbound router knows which session's reply completes it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClarifyContext {
    pub channel_id: String,
    pub conversation_id: String,
    pub session_key: String,
}

/// Durable awaiting record for one clarify step, stored verbatim in the
/// `coord_task` metadata under [`CLARIFY_META_KEY`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClarifyTaskMeta {
    /// The question shown to the user (`{input}` already substituted).
    pub question: String,
    /// Optional menu; empty → free-text answer, non-empty → pick-one.
    #[serde(default)]
    pub choices: Vec<String>,
    /// Channel the question is delivered to (e.g. `"telegram"`).
    #[serde(default)]
    pub channel_id: String,
    /// Conversation within the channel.
    #[serde(default)]
    pub conversation_id: String,
    /// Session key whose next reply is taken as the answer. Matches the value
    /// the inbound router derives for an incoming message, exactly like the
    /// `ask_user` tool's session-keyed clarification.
    #[serde(default)]
    pub session_key: String,
}

impl ClarifyTaskMeta {
    /// Serialise to the JSON value stored under [`CLARIFY_META_KEY`].
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|e| {
            tracing::error!(%e, "ClarifyTaskMeta serialization failed");
            Value::Null
        })
    }

    /// Recover the clarify record from a `coord_task`'s metadata, if present.
    /// On a present-but-malformed block (corruption, schema drift) the
    /// malformed JSON is logged so the dispatcher can diagnose a stuck
    /// clarify step instead of silently dropping the user's pending question.
    #[must_use]
    pub fn from_metadata(metadata: &Value) -> Option<Self> {
        let raw = metadata.get(CLARIFY_META_KEY)?;
        match serde_json::from_value(raw.clone()) {
            Ok(meta) => Some(meta),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    key = CLARIFY_META_KEY,
                    "ClarifyTaskMeta failed to deserialise — clarify step will not be recognised"
                );
                None
            }
        }
    }

    /// Build the [`ClarificationRequest`] used to interpret the user's reply —
    /// mirrors `AskUserTool::build_request` so number/label/free-text matching
    /// behaves identically for workflow clarifications and `ask_user`.
    #[must_use]
    pub fn build_request(&self) -> ClarificationRequest {
        if self.choices.is_empty() {
            ClarificationRequest::text(&self.question)
        } else {
            let options: Vec<ClarificationOption> = self
                .choices
                .iter()
                .map(|c| ClarificationOption::new(c, c))
                .collect();
            ClarificationRequest::select(&self.question, options)
        }
    }

    /// Render the channel-facing prompt.
    ///
    /// Delegates to [`crate::clarification::render`] rather than formatting its
    /// own menu. There used to be three hand-rolled copies of the same numbered
    /// list — here, in `ask_user`, and (labels only, silently dropping every
    /// description) in the Panel — each claiming in a comment to match the
    /// others. One renderer, one shape, nothing to keep in sync.
    #[must_use]
    pub fn rendered_prompt(&self) -> String {
        let req = self.build_request();
        let Some(first_question) = req.first() else {
            return String::new();
        };
        crate::clarification::render::render(first_question, 0, 1).text
    }
}

/// Whether `task` is a workflow clarify step — detected by the presence of the
/// clarify metadata block, independent of the owner sentinel so a hand-built
/// task is recognised too.
#[must_use]
pub fn is_clarify_task(task: &CoordTask) -> bool {
    task.metadata.get(CLARIFY_META_KEY).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select_meta() -> ClarifyTaskMeta {
        ClarifyTaskMeta {
            question: "Deploy where?".into(),
            choices: vec!["staging".into(), "production".into()],
            channel_id: "telegram".into(),
            conversation_id: "user-1".into(),
            session_key: "telegram:bot:1:user-1".into(),
        }
    }

    fn text_meta() -> ClarifyTaskMeta {
        ClarifyTaskMeta {
            question: "Which file?".into(),
            choices: vec![],
            channel_id: "telegram".into(),
            conversation_id: "user-1".into(),
            session_key: "sess".into(),
        }
    }

    #[test]
    fn value_roundtrips_through_metadata() {
        let meta = select_meta();
        let metadata = serde_json::json!({ CLARIFY_META_KEY: meta.to_value() });
        let back = ClarifyTaskMeta::from_metadata(&metadata).expect("present");
        assert_eq!(back, meta);
    }

    #[test]
    fn from_metadata_absent_returns_none() {
        let metadata = serde_json::json!({ "managed_by": "dispatcher" });
        assert!(ClarifyTaskMeta::from_metadata(&metadata).is_none());
    }

    #[test]
    fn build_request_text_vs_select() {
        assert!(!text_meta()
            .build_request()
            .first()
            .expect("text request should have at least one question")
            .has_options());
        let req = select_meta().build_request();
        let first = req
            .first()
            .expect("select request should have at least one question");
        assert!(first.has_options());
        assert_eq!(first.options.len(), 2);
    }

    #[test]
    fn rendered_prompt_numbers_choices() {
        let p = select_meta().rendered_prompt();
        assert!(p.contains("1. staging"));
        assert!(p.contains("2. production"));
        assert!(p.contains("number"));
        assert!(text_meta()
            .rendered_prompt()
            .contains("Reply with your answer"));
    }
}
