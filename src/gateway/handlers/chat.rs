//! Chat Handlers
//!
//! High-level chat control handlers that wrap agent operations with
//! simpler semantics for chat-focused clients.
//!
//! Methods:
//! - `chat.send` - Send a message (wraps agent.run)
//! - `chat.abort` - Abort message generation
//! - `chat.history` - Get chat history
//! - `chat.models.list` - List usable model choices
//! - `chat.clear` - Clear chat history
//! - `chat.rewind` - Drop the conversation from a given event seq onward
//!   (server half of edit-and-resend; the client then calls `chat.send`)

mod answers;
mod code_evidence;
pub mod feedback;
mod history_feedback;
#[cfg(test)]
mod tool_history_tests;
pub(super) use answers::stamped_answer;
#[cfg(test)]
pub(super) use history_feedback::MAX_HISTORY_FEEDBACK_BYTES;
pub(super) use history_feedback::{budgeted_feedback, HistoryCandidate};

use std::collections::{HashMap, HashSet};

#[cfg(feature = "handoff-bench")]
use crate::gateway::handoff::ChatAdmission;
use crate::session::events::{EventSeq, SessionEvent, ToolOutput, TurnId};
use crate::sync_primitives::Arc;
use aleph_protocol::providers::ChatModelsListResult;
use aleph_protocol::session_thread::{
    ChatHistoryScrollbackRequest, ChatHistoryScrollbackResponse, HistoryToolCall,
    HistoryToolStatus, ScrollbackStatus,
};
use aleph_protocol::workbench::catalog::{SourceKey, SourceKind};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::debug;

use super::super::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use super::super::router::SessionKey;
use super::super::session_store::types::{HistoryRead, ScrollbackRead};
use super::super::session_store::SessionStore;
use super::super::visibility;
use super::agent::{AgentRunManager, AgentRunParams};
use super::{parse_params, service_unavailable};

pub fn handle_models_list(request: JsonRpcRequest) -> JsonRpcResponse {
    let Some(snapshot) = crate::providers::session_model_handle::selectable_models() else {
        return service_unavailable(request, "Selectable model publication is unavailable");
    };
    let result = ChatModelsListResult {
        items: snapshot.choices(),
    };
    JsonRpcResponse::success(request.id, json!(result))
}

// ============================================================================
// Request/Response Types
// ============================================================================

// `chat.send` accepts the same shape as `agent.run` — see
// `AgentRunParams::input` (`#[serde(alias = "message")]`). One shared struct,
// no field-by-field copy. Historical `SendParams` is gone.

/// Response for chat.send request
#[derive(Debug, Clone, Serialize)]
pub struct SendResponse {
    /// Unique run identifier
    pub run_id: String,
    /// Resolved session key
    pub session_key: String,
    /// Whether streaming is enabled
    pub streaming: bool,
}

/// Parameters for chat.abort request
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct AbortParams {
    /// Run ID to abort
    pub run_id: String,
    /// Session whose waiting backlog should be abandoned along with the run.
    ///
    /// Optional so older clients keep working, but a client that omits it
    /// leaves the lane loaded: cancelling frees the session slot,
    /// the lane wakes its front waiter, and the messages the user just said they
    /// did not want start firing one full agent run at a time. `/stop` has
    /// purged the lane since Round-5; Panel and CLI were given the same lane in
    /// the same round but no way to reach `purge`.
    #[serde(default)]
    pub session_key: Option<String>,
    /// Cancel only a managed `chat.send` run, without a session-wide stop or purge.
    #[serde(default)]
    pub run_only: bool,
}

/// Parameters for chat.history request
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct HistoryParams {
    /// Session key to get history for
    pub session_key: String,
    /// Opt in on reconnect, not on every scrollback or plan read.
    #[serde(default)]
    pub context_progress: bool,
    /// Maximum number of messages to return
    #[serde(default)]
    pub limit: Option<usize>,
    /// Cursor for pagination: return only messages strictly older than this
    /// timestamp. Accepts an RFC 3339 / ISO 8601 string or a bare Unix-seconds
    /// integer. Pass the oldest timestamp of the previous page to fetch the
    /// next-older page. Unparseable values are treated as "no cursor".
    #[serde(default)]
    pub before: Option<String>,
    // Decode the cursor shape only after the session is admitted.
    #[serde(default)]
    pub scrollback: Option<serde_json::Value>,
    #[serde(default)]
    pub run_observation: Option<super::observation::ObservationRequest>,
    /// A claimed room has a key before its first message writes session metadata.
    #[serde(default)]
    pub room_project_id: Option<String>,
}

/// Parse the `chat.history` `before` cursor into the instant it names.
///
/// Accepts an RFC 3339 timestamp — the spelling this very endpoint serves, so
/// the natural client move of echoing back the oldest row's `timestamp` works
/// — or a bare integer, which is resolved by the SAME seconds/milliseconds
/// boundary the stored rows are. That second half matters because the store
/// writes both units (see [`MessageRecord::timestamp`]); reading a bare number
/// as seconds unconditionally would put a millisecond cursor in the year
/// 58536, i.e. "everything is older than this".
///
/// An instant, not a number, because the value is about to be ranked against a
/// mixed-unit column and there is no unit a bare `i64` could carry that would
/// be right for both halves of it.
///
/// Returns `None` for empty / unparseable input so a malformed cursor degrades
/// to an un-paginated (most-recent) fetch rather than erroring the request.
///
/// [`MessageRecord::timestamp`]: crate::gateway::session_store::types::MessageRecord::timestamp
fn parse_before(raw: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(n) = trimmed.parse::<i64>() {
        return chrono::DateTime::from_timestamp_millis(
            crate::gateway::session_store::types::stamp_millis(n),
        );
    }
    chrono::DateTime::parse_from_rfc3339(trimmed)
        .ok()
        .map(|dt| dt.with_timezone(&chrono::Utc))
}

/// Parameters for chat.clear request
#[derive(Debug, Clone, Deserialize)]
pub struct ClearParams {
    /// Session key to clear
    pub session_key: String,
}

const SCROLLBACK_MAX_ROWS: usize = 200;
const SCROLLBACK_TOKEN_MAX_BYTES: usize = 4096;
const SCROLLBACK_TOKEN_VERSION: u8 = 1;

// The token identifies a projection row, not the caller or their authority.
fn decode_scrollback_boundary(token: &str, canonical: &str) -> Option<String> {
    if token.len() > SCROLLBACK_TOKEN_MAX_BYTES {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(token).ok()?;
    let (version, session, row): (u8, String, String) = serde_json::from_slice(&bytes).ok()?;
    (version == SCROLLBACK_TOKEN_VERSION && session == canonical).then_some(row)
}

fn encode_scrollback_boundary(canonical: &str, row: &str) -> Option<String> {
    if canonical.len().saturating_add(row.len()) > SCROLLBACK_TOKEN_MAX_BYTES {
        return None;
    }
    let bytes = serde_json::to_vec(&(SCROLLBACK_TOKEN_VERSION, canonical, row)).ok()?;
    let len = base64::encoded_len(bytes.len(), false)?;
    (len <= SCROLLBACK_TOKEN_MAX_BYTES).then(|| URL_SAFE_NO_PAD.encode(bytes))
}

/// Parameters for chat.rewind request
#[derive(Debug, Clone, Deserialize)]
pub struct RewindParams {
    /// Session key to rewind
    pub session_key: String,
    /// First event seq to retire — INCLUSIVE. Everything with `seq >= this`
    /// leaves the live conversation (event log) and its projected rows are
    /// deleted from the transcript; everything with `seq < this` survives
    /// untouched, as do transcript rows that were never projected from an event
    /// (boot-time orphan notices, legacy rows).
    ///
    /// The caller passes the seq of the message it wants to REPLACE, taken from
    /// the id that message already carries: the projector writes row ids as
    /// `"{session_key}:{seq}"` (see
    /// [`crate::session::projection::parse_source_seq`]). To edit-and-resend a
    /// user message, rewind at that message's seq — it and everything after it
    /// disappear — then `chat.send` the new text. `chat.rewind` never appends
    /// the replacement itself.
    ///
    /// Must be >= 1 (the first append lands at seq 1).
    pub seq: u64,
}

/// Params for chat.context_estimate.
#[derive(Debug, serde::Deserialize)]
pub struct EstimateParams {
    pub session_key: String,
}

/// A chat message in the history
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_feedback: Option<aleph_protocol::workbench::selection::Selection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<aleph_protocol::workbench::answer::PresentedAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_agent_id: Option<String>,
    /// Stable projection row ID, emitted only on an opt-in history read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Projected event sequence used to join room-member messages and assistant traces.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_seq: Option<u64>,
    /// Message role (user, assistant, system)
    pub role: String,
    /// Message content
    pub content: String,
    /// Timestamp (ISO 8601)
    pub timestamp: String,
    /// Optional run ID that generated this message
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// Authorized durable tool snapshot, keyed independently of pagination.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call: Option<HistoryToolCall>,
    /// Last-turn context-window occupancy (provider-reported prompt tokens),
    /// persisted on assistant turns so the Panel gauge re-projects on reload.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u32>,
    /// The model's authoritative context window for that turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    /// Run-cumulative token total (gauge tooltip).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    /// Who typed this, in a multi-human project room (spec §6.2). `None` in
    /// every single-author session, which is why the Panel must treat absence
    /// as "the session's own user" rather than as "unknown".
    ///
    /// The id, not a name: the Panel resolves names through `users.list`, so a
    /// rename is reflected in history instead of frozen into it — the same
    /// reason the event stores the id and `thinker::nudges::speaker_label`
    /// resolves at render time for the model's half.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author_user_id: Option<String>,
}

/// Only a matching log boundary can prove that a turn had no reply. An
/// absent transcript row can also mean the projector has not caught up yet.
fn history_outcome_without_reply(
    events: &[crate::session::events::SessionEventRecord],
    outcome: &aleph_protocol::SessionOutcome,
    canonical: &str,
    rows: &mut [crate::gateway::session_store::types::MessageRecord],
) -> Option<bool> {
    let seq = outcome.result.seq.parse::<u64>().ok()?;
    let index = events
        .binary_search_by_key(&seq, |record| record.seq)
        .ok()?;
    let run = &outcome.result.run_id;
    let SessionEvent::RunFinished {
        run_id,
        outcome,
        at: finished,
    } = &events[index].event
    else {
        return None;
    };
    if run_id != run
        || events[index + 1..]
            .iter()
            .any(|r| matches!(r.event, SessionEvent::RunStarted { .. }))
    {
        return None;
    }
    if crate::session::store::standalone_abandonment(run_id, *outcome, &events[..index]) {
        return Some(true);
    }
    // A direct command commits receipt, reply, finish and stamp together.
    // The page can still be between the row insert and the metadata update.
    // Complete only an exact, unstamped row in this response from the durable log.
    if let [.., receipt, reply] = &events[..index] {
        if let (
            SessionEvent::ToolResult { turn_id, at, .. }
            | SessionEvent::ToolError { turn_id, at, .. },
            SessionEvent::AssistantMessage {
                turn_id: answer,
                content,
                at: written,
                ..
            },
            Some(SessionEvent::AssistantRunMeta {
                run_id: stamped,
                at: closed,
                ..
            }),
        ) = (
            &receipt.event,
            &reply.event,
            events.get(index + 1).map(|r| &r.event),
        ) {
            if turn_id == answer
                && at == written
                && written == closed
                && stamped == run
                && !content.text.trim().is_empty()
            {
                let opener = events[..index]
                    .iter()
                    .rev()
                    .find_map(|record| match &record.event {
                        SessionEvent::RunStarted { run_id, .. } => Some(run_id),
                        _ => None,
                    });
                if opener != Some(run)
                    || finished != written
                    || !events[index - 2..=index + 1]
                        .windows(2)
                        .all(|pair| pair[0].seq.checked_add(1) == Some(pair[1].seq))
                {
                    return None;
                }
                let row = rows.iter_mut().rev().find(|row| {
                    row.role == "assistant"
                        && row.content == content.text
                        && crate::session::projection::parse_source_seq(&row.id, canonical)
                            == Some(reply.seq)
                })?;
                let fields = row
                    .metadata
                    .get_or_insert_with(|| json!({}))
                    .as_object_mut()?;
                let stamp = fields.entry("run_id").or_insert_with(|| json!(run));
                return (stamp.as_str() == Some(run.as_str())).then_some(false);
            }
        }
    }
    let mut empty = true;
    for record in events[..index].iter().rev() {
        match &record.event {
            SessionEvent::RunStarted { run_id, .. } => return Some(run_id == run && empty),
            SessionEvent::AssistantMessage { content, .. } if !content.text.trim().is_empty() => {
                empty = false
            }
            _ => {}
        }
    }
    Some(false)
}

type HistoryCallKey<'a> = (TurnId, &'a str);

// Approval ordering constrains history identity only, independently of recovery.
#[derive(Default, Clone, Copy, PartialEq)]
enum HistoryApproval {
    #[default]
    Untracked,
    Dispatch {
        hook_seen: bool,
    },
    WaitingForDispatch {
        hook_seen: bool,
    },
    Executing,
    WaitingForSandbox,
    Settled,
    Invalid,
}

impl HistoryApproval {
    fn observe(&mut self, event: &SessionEvent) {
        use crate::session::events::{ApprovalSource, ParkReason};
        use HistoryApproval::*;
        use SessionEvent::*;

        *self = match (*self, event) {
            (Untracked, ToolExecutionTracked { .. }) => Dispatch { hook_seen: false },
            // Dispatch can recheck gates after a rewrite, but runs BeforeToolCall once.
            (
                Dispatch { hook_seen: false },
                ToolCallParked {
                    reason: ParkReason::PreHook,
                    ..
                },
            ) => WaitingForDispatch { hook_seen: true },
            (
                Dispatch { hook_seen },
                ToolCallParked {
                    reason: ParkReason::Approval,
                    ..
                },
            ) => WaitingForDispatch { hook_seen },
            (
                WaitingForDispatch { hook_seen },
                ToolCallApproved {
                    by: ApprovalSource::User,
                    ..
                },
            ) => Dispatch { hook_seen },
            (
                Dispatch { .. },
                ToolCallApproved {
                    by: ApprovalSource::Trusted,
                    ..
                },
            ) => *self,
            (Dispatch { .. }, ToolExecutionAdmitted { .. }) => Executing,
            // Each sandbox elevation inside execute requires its own human answer.
            (
                Executing,
                ToolCallParked {
                    reason: ParkReason::Approval,
                    ..
                },
            ) => WaitingForSandbox,
            (
                WaitingForSandbox,
                ToolCallApproved {
                    by: ApprovalSource::User,
                    ..
                },
            ) => Executing,
            // Execution evidence checks whether repeated receipts agree.
            (Executing | Settled, ToolExecutionSettled { .. }) => Settled,
            (
                _,
                ToolCallParked { .. }
                | ToolCallApproved { .. }
                | ToolCallDenied { .. }
                | ToolExecutionAdmitted { .. }
                | ToolExecutionSettled { .. },
            ) => Invalid,
            _ => *self,
        };
    }
}

#[derive(Default)]
struct HistoryCall<'a> {
    request: Option<(&'a str, &'a str)>,
    result: Option<(EventSeq, &'a ToolOutput)>,
    evidence: crate::session::tool_execution::ToolExecutionEvidence<'a>,
    approval: HistoryApproval,
    child: bool,
    unique_delivery: bool,
}

pub(super) struct HistoryToolSource<'a> {
    pub(super) request_row_id: Option<String>,
    pub(super) run_id: &'a str,
    pub(super) call_id: &'a str,
    pub(super) name: &'a str,
    pub(super) result: Option<(EventSeq, &'a ToolOutput)>,
    pub(super) state: crate::session::tool_execution::ToolExecutionState,
    delivery_missing: bool,
}

pub(super) enum HistoryCodeEvidence {
    Changes(aleph_protocol::Presentation),
    Check(aleph_protocol::session_thread::HistoryCodeCheck),
    PresentationOmitted,
}

/// Resolve both rows against the entire active log, even for a one-row page.
/// Only the request establishes the run, since repair can deliver in another run.
pub(super) fn history_tool_sources<'a>(
    canonical: &'a str,
    snapshot: &'a crate::session::store::RecoveryEvents,
    page_rows: &HashSet<EventSeq>,
) -> impl Iterator<Item = (EventSeq, HistoryToolSource<'a>)> + 'a {
    use super::chat_presentation::safe_tool_address;
    use crate::session::tool_execution::{self, ToolExecutionSettlement, ToolExecutionState};

    let mut run = None;
    let mut calls = HashMap::<HistoryCallKey<'_>, HistoryCall<'_>>::new();
    let mut addresses = HashMap::new();
    let mut sources = HashMap::new();
    let mut previous = 0;
    let mut ordered = true;
    for record in &snapshot.events {
        ordered &= record.seq > previous;
        previous = record.seq;
        match &record.event {
            SessionEvent::RunStarted { run_id, .. } => run = Some(run_id.as_str()),
            SessionEvent::RunFinished { run_id, .. } if run == Some(run_id.as_str()) => run = None,
            _ => {}
        }
        let Some(key) = tool_execution::call_key(&record.event) else {
            continue;
        };
        let call = calls.entry(key).or_default();
        call.approval.observe(&record.event);
        let evidence = &mut call.evidence;
        // Check the settlement before observing delivery. A later settlement cannot
        // repair the ordering, and a second delivery invalidates both candidates.
        match &record.event {
            SessionEvent::ToolResult { output, .. } => {
                call.unique_delivery = !evidence.delivered()
                    && matches!(
                        evidence.recovery_state(false),
                        ToolExecutionState::Settled(ToolExecutionSettlement::Succeeded)
                    );
                if call.request.is_some() {
                    call.result = Some((record.seq, output));
                }
            }
            SessionEvent::ToolError {
                delivery_unavailable,
                ..
            } => {
                call.unique_delivery = !delivery_unavailable
                    && !evidence.delivered()
                    && matches!(
                        evidence.recovery_state(false),
                        ToolExecutionState::Settled(
                            ToolExecutionSettlement::Failed
                                | ToolExecutionSettlement::ReadOnlyFailed
                        )
                    );
            }
            _ => {}
        }
        evidence.observe(record.seq, &record.event);
        match &record.event {
            SessionEvent::ToolExecutionTracked {
                parent: Some(_), ..
            } => {
                call.child = true;
                continue;
            }
            SessionEvent::ToolCallRequested { name, .. } => {
                let Some(run_id) = run else { continue };
                // Preserve the first display snapshot, but never use it as proof of uniqueness.
                call.request.get_or_insert((run_id, name));
                addresses
                    .entry((run_id, key.1))
                    .and_modify(|unique| *unique = false)
                    .or_insert(true);
            }
            SessionEvent::ToolResult { .. } | SessionEvent::ToolError { .. } => {}
            _ => continue,
        }
        if page_rows.contains(&record.seq) {
            sources.insert(record.seq, key);
        }
    }

    sources.into_iter().filter_map(move |(seq, key)| {
        let call = calls.get(&key)?;
        let (run_id, name) = call.request?;
        let call_id = key.1;
        if call.child || !safe_tool_address(run_id) || !safe_tool_address(call_id) {
            return None;
        }
        let evidence = &call.evidence;
        let state =
            evidence.recovery_state(snapshot.retired_tool_executions.contains(key.0, key.1));
        let request_row_id = evidence
            .request()
            .filter(|_| {
                ordered
                    && !snapshot.history_gap
                    && call.approval == HistoryApproval::Settled
                    && !canonical.is_empty()
                    && addresses.get(&(run_id, call_id)) == Some(&true)
                    && call.unique_delivery
                    && matches!(state, ToolExecutionState::Settled(_))
                    && safe_tool_address(name)
                    && evidence.matches_root_target(name)
            })
            .map(|request| crate::session::projection::row_id(canonical, request));
        Some((
            seq,
            HistoryToolSource {
                request_row_id,
                run_id,
                call_id,
                name,
                result: call.result,
                state,
                delivery_missing: (evidence.delivered()
                    || matches!(state, ToolExecutionState::Settled(_)))
                    && !evidence.delivery_available(),
            },
        ))
    })
}

fn history_tool_calls(
    canonical: &str,
    snapshot: &crate::session::store::RecoveryEvents,
    page_rows: &HashSet<EventSeq>,
) -> HashMap<EventSeq, HistoryToolCall> {
    use super::chat_presentation::{mask_and_bound_presentation, safe_tool_address};
    use crate::exec::masker::SecretMasker;
    use crate::session::tool_execution::{ToolExecutionSettlement, ToolExecutionState};

    let observed_through = snapshot.events.last().map_or(0, |record| record.seq);
    let masker = SecretMasker::new();
    history_tool_sources(canonical, snapshot, page_rows)
        .map(|(seq, call)| {
            let state = call.state;
            let status = match state {
                ToolExecutionState::Legacy
                | ToolExecutionState::Unknown
                | ToolExecutionState::Settled(ToolExecutionSettlement::OutcomeUnknown) => {
                    HistoryToolStatus::Unknown
                }
                ToolExecutionState::Unadmitted => HistoryToolStatus::NotDispatched,
                ToolExecutionState::Settled(ToolExecutionSettlement::Succeeded) => {
                    HistoryToolStatus::Succeeded
                }
                ToolExecutionState::Settled(
                    ToolExecutionSettlement::Failed | ToolExecutionSettlement::ReadOnlyFailed,
                ) => HistoryToolStatus::Failed,
                ToolExecutionState::Settled(
                    ToolExecutionSettlement::AuthorizationRefusedBeforeEntry,
                ) => HistoryToolStatus::AuthorizationRefused,
                ToolExecutionState::Settled(ToolExecutionSettlement::Cancelled) => {
                    HistoryToolStatus::Cancelled
                }
            };
            let duration_ms = call.result.map(|(_, result)| result.metadata.latency_ms);
            let evidence = call.code_evidence(&masker);
            let evidence_revision = evidence
                .as_ref()
                .filter(|body| body.is_available())
                .and_then(|_| call.result.map(|(seq, _)| seq.to_string()));
            let (presentation, presentation_omitted, code_check) = match evidence {
                Some(HistoryCodeEvidence::Changes(body)) => (Some(body), false, None),
                Some(HistoryCodeEvidence::Check(check)) => (None, false, Some(check)),
                Some(HistoryCodeEvidence::PresentationOmitted) => (None, true, None),
                None => {
                    // Preserve legacy display cards even when they cannot serve as evidence.
                    let mut presentation = call
                        .result
                        .and_then(|(_, result)| result.metadata.presentation.clone());
                    let omitted = mask_and_bound_presentation(&masker, &mut presentation);
                    (presentation, omitted, None)
                }
            };
            (
                seq,
                HistoryToolCall {
                    request_row_id: call.request_row_id.filter(|_| !presentation_omitted),
                    evidence_revision,
                    run_id: call.run_id.into(),
                    call_id: call.call_id.into(),
                    name: if safe_tool_address(call.name) {
                        call.name
                    } else {
                        "tool"
                    }
                    .into(),
                    status,
                    observed_through,
                    delivery_missing: presentation_omitted || call.delivery_missing,
                    duration_ms,
                    presentation,
                    code_check,
                },
            )
        })
        .collect()
}

/// Resolve a bounded selection from the caller's already authorized session snapshot.
/// The canonical session, request row, run and call identify the owner. The caller
/// must compare the returned delivery revision before using a saved reference.
pub fn history_evidence<'a>(
    canonical: &str,
    snapshot: &crate::session::store::RecoveryEvents,
    requests: &'a [SourceKey],
) -> Vec<(&'a SourceKey, HistoryToolCall)> {
    use crate::session::projection::{parse_source_seq, row_id};

    if requests.len() > SCROLLBACK_MAX_ROWS {
        return Vec::new();
    }
    let selected: HashMap<_, _> = requests
        .iter()
        .filter(|key| key.kind == SourceKind::Evidence && key.session == canonical)
        .filter_map(|key| {
            let seq = parse_source_seq(&key.id, canonical)?;
            (key.id == row_id(canonical, seq)).then_some((seq, key))
        })
        .collect();
    if selected.is_empty() {
        return Vec::new();
    }
    let rows = selected.keys().copied().collect();
    history_tool_calls(canonical, snapshot, &rows)
        .into_iter()
        .filter_map(|(seq, card)| {
            card.evidence_revision.as_ref()?;
            let key = *selected.get(&seq)?;
            (card.request_row_id.as_ref() == Some(&key.id)).then_some((key, card))
        })
        .collect()
}

// ============================================================================
// Handler Functions
// ============================================================================

/// Retry handles are distinct from RPC IDs and conversation-history row IDs.
/// A malformed retry must never silently turn into a fresh launch.
pub fn retry_message_id(
    params: Option<&serde_json::Value>,
) -> Result<Option<String>, &'static str> {
    match params.and_then(|p| p.get("retry_message_id")) {
        None => Ok(None),
        Some(serde_json::Value::String(id)) if matches!(id.len(), 101 | 166) => {
            Ok(Some(id.clone()))
        }
        _ => Err("Invalid retry_message_id. Supply the original message_id."),
    }
}

/// Chat send preserves `agent.run` inputs and adds an explicit exact-run opt-in.
#[derive(Debug, Deserialize)]
pub struct ChatSendParams {
    #[serde(default)]
    pub independent_chat: bool,
    pub expected_revision: Option<u64>,
    #[serde(flatten)]
    pub agent: AgentRunParams,
    /// Unlike `chat.abort.run_only`, this opts the receipt into exact cancellation;
    /// it does not request a stop.
    #[serde(default)]
    pub run_only: bool,
    pub queue_mode: Option<ChatQueueMode>,
    pub interrupt_run_id: Option<String>,
}

/// Named opt-in modes for the Core chat wait lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatQueueMode {
    Queue,
    ForceInsert,
}

/// Whether the originating connection can control its account's queued Chat drafts.
pub fn chat_queue_controls_available() -> bool {
    crate::gateway::caller_identity::current_session_control_user().is_some()
}

impl ChatSendParams {
    pub fn validate_queue_params(&self) -> Result<(), &'static str> {
        if self.interrupt_run_id.is_some() && self.queue_mode != Some(ChatQueueMode::ForceInsert) {
            return Err("interrupt_run_id requires queue_mode=force_insert");
        }
        if self
            .interrupt_run_id
            .as_deref()
            .is_some_and(|id| id.trim().is_empty())
        {
            return Err("interrupt_run_id cannot be empty");
        }
        if self.agent.input.trim().is_empty()
            && self.queue_mode != Some(ChatQueueMode::ForceInsert)
            && (self.queue_mode != Some(ChatQueueMode::Queue) || self.agent.attachments.is_empty())
        {
            return Err("Message cannot be empty");
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueueWithdrawParams {
    session_key: String,
    run_id: String,
    action: crate::gateway::busy_queue::recovery::WithdrawAction,
    idempotency_key: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueueReadParams {
    session_key: String,
    recovery_id: String,
    offset: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueueAckParams {
    session_key: String,
    recovery_id: String,
    idempotency_key: String,
}

fn queue_key_valid(key: &str) -> bool {
    !key.trim().is_empty() && key.len() <= 256 && !key.chars().any(char::is_control)
}

async fn queue_scope(raw: &str, sessions: &dyn SessionStore) -> Option<(SessionKey, String)> {
    let key = SessionKey::from_key_string(raw)?;
    if key.to_key_string() != raw {
        return None;
    }
    let owner = crate::gateway::caller_identity::current_session_control_user()?;
    let meta = sessions.get_metadata(&key).await.ok()??;
    visibility::session_visible(&meta).then_some((key, owner))
}

pub async fn handle_queue_withdraw(
    request: JsonRpcRequest,
    sessions: Arc<dyn SessionStore>,
    runs: Option<Arc<AgentRunManager>>,
) -> JsonRpcResponse {
    let params: QueueWithdrawParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if !queue_key_valid(&params.idempotency_key) || !queue_key_valid(&params.run_id) {
        return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Invalid queue operation key");
    }
    let Some((session, owner)) = queue_scope(&params.session_key, sessions.as_ref()).await else {
        return visibility::not_found_response(request.id);
    };
    let Some(runs) = runs.filter(|runs| runs.supports_chat_queue()) else {
        return service_unavailable(request, "Chat queue is unavailable");
    };
    match runs
        .withdraw_panel_draft(
            &session,
            &owner,
            &params.run_id,
            params.action,
            &params.idempotency_key,
        )
        .await
    {
        Ok(result) => JsonRpcResponse::success(request.id, result),
        Err(crate::gateway::busy_queue::recovery::REFUSED) => {
            visibility::not_found_response(request.id)
        }
        Err(reason) => JsonRpcResponse::error(request.id, INVALID_PARAMS, reason),
    }
}

pub async fn handle_queue_recovery_read(
    request: JsonRpcRequest,
    sessions: Arc<dyn SessionStore>,
    runs: Option<Arc<AgentRunManager>>,
) -> JsonRpcResponse {
    let params: QueueReadParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let Some((session, owner)) = queue_scope(&params.session_key, sessions.as_ref()).await else {
        return visibility::not_found_response(request.id);
    };
    if !runs.is_some_and(|runs| runs.supports_chat_queue()) {
        return service_unavailable(request, "Chat queue is unavailable");
    }
    match crate::gateway::busy_queue::recovery::read(
        &session.to_key_string(),
        &owner,
        &params.recovery_id,
        params.offset,
    ) {
        Ok(result) => JsonRpcResponse::success(request.id, result),
        Err(crate::gateway::busy_queue::recovery::REFUSED) => {
            visibility::not_found_response(request.id)
        }
        Err(reason) => JsonRpcResponse::error(request.id, INVALID_PARAMS, reason),
    }
}

pub async fn handle_queue_recovery_ack(
    request: JsonRpcRequest,
    sessions: Arc<dyn SessionStore>,
    runs: Option<Arc<AgentRunManager>>,
) -> JsonRpcResponse {
    let params: QueueAckParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if !queue_key_valid(&params.idempotency_key) {
        return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Invalid queue operation key");
    }
    let Some((session, owner)) = queue_scope(&params.session_key, sessions.as_ref()).await else {
        return visibility::not_found_response(request.id);
    };
    if !runs.is_some_and(|runs| runs.supports_chat_queue()) {
        return service_unavailable(request, "Chat queue is unavailable");
    }
    match crate::gateway::busy_queue::recovery::ack(
        &session.to_key_string(),
        &owner,
        &params.recovery_id,
        &params.idempotency_key,
    ) {
        Ok(result) => JsonRpcResponse::success(request.id, result),
        Err(crate::gateway::busy_queue::recovery::REFUSED) => {
            visibility::not_found_response(request.id)
        }
        Err(reason) => JsonRpcResponse::error(request.id, INVALID_PARAMS, reason),
    }
}

/// Catalog submits use only the reviewed session and Core-rendered message. Both engine
/// paths call this before routing, queue admission, or any conversation side effect.
pub async fn admit_catalog_submission(
    request: &JsonRpcRequest,
    store: Option<Arc<dyn SessionStore>>,
) -> Result<(), JsonRpcResponse> {
    let Some(params) = request
        .params
        .as_ref()
        .filter(|p| p.get("catalog_submission").is_some())
    else {
        return Ok(());
    };
    let denied = || {
        JsonRpcResponse::error(
            request.id.clone(),
            INVALID_PARAMS,
            "Catalog confirmation invalid or expired",
        )
    };
    let submission = &params["catalog_submission"];
    let reviewed = &submission["review"];
    let preview = &reviewed["preview"];
    let key = &submission["key"];
    if !params.as_object().is_some_and(|map| {
        map.keys().all(|k| {
            matches!(
                k.as_str(),
                "catalog_submission"
                    | "expected_revision"
                    | "model_override"
                    | "message"
                    | "session_key"
                    | "project_id"
                    | "channel"
                    | "stream"
                    | "idempotency_key"
            )
        })
    }) || !submission.as_object().is_some_and(|map| map.len() == 2)
        || params["channel"] != "gui:chat"
        || params["stream"] != true
        || !params["idempotency_key"]
            .as_str()
            .is_some_and(queue_key_valid)
        || key != &reviewed["key"]
        || key["session"] != params["session_key"]
        || preview["action"] != "send_to_chat"
        || preview["recipient"] != params["session_key"]
        || params["message"] != reviewed["message"]
        || params
            .get("project_id")
            .is_some_and(|p| p != &preview["project"])
    {
        return Err(denied());
    }
    let query = JsonRpcRequest::with_id(
        "workbench.review",
        Some(json!({
            "key": key, "session_instance": reviewed["session_instance"],
            "revision": preview["revision"], "button_id": preview["button_id"],
        })),
        json!(0),
    );
    let current = super::workbench::handle(query, store.ok_or_else(denied)?).await;
    if current.result.as_ref() != Some(reviewed) {
        return Err(denied());
    }
    Ok(())
}

/// Independent chat sends must be admitted before routing to a worker.
pub fn requires_chat_admission(key: &SessionKey) -> bool {
    crate::gateway::handoff::desktop_key(key)
}

pub async fn handle_switch_agent(
    request: JsonRpcRequest,
    runs: Arc<AgentRunManager>,
) -> JsonRpcResponse {
    #[cfg(feature = "handoff-bench")]
    let timer = crate::gateway::handoff::bench::HandoffTimer::received();
    let change = match parse_params(&request) {
        Ok(change) => change,
        Err(error) => return error,
    };
    let Some(service) = runs.handoff() else {
        return crate::gateway::handoff::HandoffError::Unavailable.into_response(request.id);
    };
    let switch = service.switch_agent(change);
    #[cfg(feature = "handoff-bench")]
    let switch = crate::gateway::handoff::bench::scope(timer, switch);
    match switch.await {
        Ok(binding) => JsonRpcResponse::success(request.id, json!(binding)),
        Err(error) => error.into_response(request.id),
    }
}

#[cfg(feature = "handoff-bench")]
pub fn chat_send_timer() -> impl FnOnce(ChatAdmission) -> ChatAdmission {
    use crate::gateway::handoff::bench::{HandoffTimer, SendTimer};

    let timer = HandoffTimer::received();
    move |mut admission| {
        if admission.turn.binding.revision > 0 {
            admission.turn.timer = SendTimer::new(timer);
        }
        admission
    }
}

/// Handle chat.send RPC request
///
/// Sends a message and starts agent execution. This is a high-level wrapper
/// around `agent.run` with simpler semantics for chat-focused clients.
pub async fn handle_send(
    request: JsonRpcRequest,
    run_manager: Arc<AgentRunManager>,
) -> JsonRpcResponse {
    if !super::agent::valid_worktree_hint(&request) {
        return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Invalid worktree session");
    }
    if request
        .params
        .as_ref()
        .is_some_and(|p| p.get("reply_to_task_id").is_some())
    {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Workflow answers require the real execution engine",
        );
    }

    if request
        .params
        .as_ref()
        .is_some_and(|p| p["message"].is_object())
    {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Workspace feedback requires the real execution engine",
        );
    }
    if let Err(response) = admit_catalog_submission(&request, run_manager.session_store()).await {
        return response;
    }
    #[cfg(feature = "handoff-bench")]
    let install_timer = chat_send_timer();
    let parsed = match request.params.as_ref() {
        // Positional requests use the shared field order and cannot opt in to exact runs.
        Some(params) if params.is_array() => AgentRunParams::deserialize(params.clone())
            .map(|agent| ChatSendParams {
                independent_chat: false,
                expected_revision: None,
                agent,
                run_only: false,
                queue_mode: None,
                interrupt_run_id: None,
            })
            .map_err(|error| {
                JsonRpcResponse::error(
                    request.id.clone(),
                    INVALID_PARAMS,
                    format!("Invalid params: {error}"),
                )
            }),
        _ => parse_params(&request),
    };
    let params: ChatSendParams = match parsed {
        Ok(p) => p,
        Err(e) => return e,
    };
    if let Err(error) = params.validate_queue_params() {
        return JsonRpcResponse::error(request.id, INVALID_PARAMS, error);
    }
    if params.queue_mode.is_some() {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Chat queue and force insert require the real execution engine. Your draft was not sent.",
        );
    }
    let mut route = match run_manager.route_chat(&params).await {
        Ok(route) => route,
        Err(error) => return error.into_response(request.id),
    };
    if route.admission.is_some()
        && request
            .params
            .as_ref()
            .is_some_and(|params| params.get("retry_message_id").is_some())
    {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Independent chat retries require the real execution engine. Your message was not sent.",
        );
    }
    #[cfg(feature = "handoff-bench")]
    {
        route.admission = route.admission.map(install_timer);
    }
    let ChatSendParams {
        agent: params,
        run_only,
        ..
    } = params;

    // `peer_id` is a chat-only concept (per-peer sessions); chat.send never
    // sets it.
    let stream = params.stream;
    let agent_params = AgentRunParams {
        peer_id: None,
        ..params
    };

    let catalog = request
        .params
        .as_ref()
        .filter(|p| p.get("catalog_submission").is_some())
        .map(|_| &request);
    match run_manager
        .start_chat_run(agent_params, run_only, &mut route, catalog)
        .await
    {
        Ok(result) => {
            let response = SendResponse {
                run_id: result.run_id,
                session_key: result.session_key,
                streaming: stream,
            };
            let mut receipt = json!(response);
            if let Some(admission) = route.admission {
                receipt["agent_binding"] = json!(admission.binding());
            }
            JsonRpcResponse::success(request.id, receipt)
        }
        Err(refusal) => refusal.into_response(request.id),
    }
}

/// Drop every queued message belonging to one conversation: the addressed
/// session and, when this key has one, its derived `/btw` side lane.
///
/// # Why both, and why this is a named function
///
/// A `/btw` side question is ticketed on a lane DERIVED from the addressed key
/// (`busy_queue::register_run` → `btw::execution_session`), so purging the
/// addressed key alone leaves a queued side question in a lane that key can
/// never reach. `cancel_run` → `cancel_session` then cancels the *running*
/// side run, and that release wakes the survivor into a full LLM turn AFTER
/// the user pressed Stop — while the receipt says `dropped: 0`. To the person
/// pressing Stop there is one conversation, and
/// `inbound_router::command_handler::handle_stop` (the channel `/stop` face)
/// has purged both lanes all along; `handle_abort` copied that block's
/// ordering rule and not its both-lanes rule.
///
/// It takes a parsed [`SessionKey`], never the client's raw string: tickets
/// are registered under `SessionKey::to_key_string()`, so any accepted form
/// that does not round-trip byte-for-byte would purge a lane nothing ever
/// registered on and still answer success. `side_session_of` returns `None`
/// for an already-derived key, so this cannot mint a phantom lane.
///
/// It is a function rather than an inline expression so the guard test can
/// exercise the real composition — an inline expression can only be *restated*
/// by a test, which then passes whatever `handle_abort` does.
fn purge_conversation_lanes(session: &SessionKey) -> usize {
    crate::gateway::busy_queue::purge(&session.to_key_string())
        + crate::gateway::btw::side_session_of(session).map_or(0, |side| {
            crate::gateway::busy_queue::purge(&side.to_key_string())
        })
}

/// Handle chat.abort RPC request
///
/// Aborts an in-progress message generation.
pub async fn handle_abort(
    request: JsonRpcRequest,
    run_manager: Arc<AgentRunManager>,
    session_store: Arc<dyn SessionStore>,
) -> JsonRpcResponse {
    // Parse params
    let params: AbortParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };
    // Check the parsed key (including positional params) and any named null.
    if params.run_only
        && (params.session_key.is_some()
            || request
                .params
                .as_ref()
                .is_some_and(|p| p.get("session_key").is_some()))
    {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "run_only cannot be combined with session_key",
        );
    }

    if params.run_only {
        return match run_manager
            .cancel_run_only(&params.run_id, session_store.as_ref())
            .await
        {
            Some(Ok(cancelled)) => abort_receipt(request.id, params.run_id, cancelled, 0),
            Some(Err(_)) => JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                "Run cancellation outcome is not confirmed",
            ),
            None => visibility::not_found_response(request.id),
        };
    }

    // Visibility gate: an addressed `session_key` must belong to the caller
    // before we touch anything. `session_key` is optional (legacy clients
    // omit it), but when PRESENT it is used below to purge that session's
    // busy-queue backlog directly by string — a caller-controlled key with
    // real mutating effect, not just a hint. A malformed key that fails to
    // parse falls through unchanged: it can never match a real busy-queue
    // entry either, because every real entry is registered under a
    // canonical `SessionKey::to_key_string()` — a string that FAILS to
    // parse can therefore never equal one that succeeded. This is
    // load-bearing, not just a comment: see
    // `visibility_guards::a_canonical_session_key_always_round_trips_so_a_malformed_one_cannot_collide`.
    let parsed_session_key = match params.session_key.as_deref() {
        Some(key_str) => SessionKey::from_key_string(key_str),
        None => None,
    };
    if let Some(ref session_key) = parsed_session_key {
        let meta = match session_store.get_metadata(session_key).await {
            Ok(Some(m)) => m,
            Ok(None) => return visibility::not_found_response(request.id),
            Err(_) => return visibility::not_found_response(request.id), // fail closed (GC 3)
        };
        if !visibility::session_visible(&meta) {
            return visibility::not_found_response(request.id); // same error as missing (GC 4)
        }
    }

    // …and the run id needs its own gate, because the block above is inside
    // `if let Some(ref key_str)`. `session_key` is `#[serde(default)]
    // Option<String>`, so OMITTING it skipped every check and went straight to
    // `cancel_run` — the guard was real, and reaching it was optional. A
    // conditional gate on an optional field gates only the callers who chose to
    // fill it in.
    if !crate::gateway::handlers::agent::caller_may_address_run(
        &params.run_id,
        &run_manager,
        session_store.as_ref(),
    )
    .await
    {
        return visibility::not_found_response(request.id);
    }

    // Drop both lanes before cancelling: cancelling releases the session
    // slot, so the front waiter could be admitted before a later purge.
    // Same ordering as `/stop` in `inbound_router::command_handler::handle_stop`.
    let dropped = parsed_session_key
        .as_ref()
        .map_or(0, purge_conversation_lanes);
    let cancelled = run_manager.cancel_run(&params.run_id).await;
    abort_receipt(request.id, params.run_id, cancelled, dropped)
}

fn abort_receipt(
    request_id: Option<serde_json::Value>,
    run_id: String,
    cancelled: bool,
    dropped: usize,
) -> JsonRpcResponse {
    debug!(%run_id, cancelled, dropped, "Chat abort requested");
    JsonRpcResponse::success(
        request_id,
        json!({
            "run_id": run_id,
            "aborted": cancelled,
            "dropped": dropped,
        }),
    )
}

/// Handle chat.history RPC request
///
/// Returns the chat history for a session, plus three facts about that
/// session's *current* state that the transcript alone cannot express:
/// `active_run` (the turn in flight right now, or `null`),
/// `active_run_elapsed_ms` (how long that turn has been going, or `null`) and
/// `plan` (the durable execution list, or `null`).
///
/// # Why the age is a sibling field and not part of `active_run`
///
/// `active_run` is `string | null` on the wire and two clients read it that
/// way — the TUI's three-way parse keys off its PRESENCE (absent means an
/// older core, which is a different answer from "nothing running"), the Panel
/// off its value. Widening it into an object would have broken both to add one
/// number. It is also a DURATION rather than a start stamp: a client cannot
/// subtract a timestamp without first answering "whose clock", and across
/// machines that answer is not free.
///
/// # Why `plan` rides here too
///
/// The scratchpad execution list is durable — a markdown file that the model,
/// the `<execution_plan>` prompt layer and the stop verifier all read as the
/// source of truth. The Panel's Todo strip did **not** read it. Its only
/// sources were live `tool_call_completed` frames, the terminal `RunSummary`,
/// and its own in-memory per-tab snapshot; a client that attached fresh
/// reconstructed the list by *replaying* the persisted trace. That replay is a
/// weaker thing than it looks:
///
/// * live `agent_trace` frames are best-effort (a lagging receiver of the run's
///   broadcast flow channel, or of a WS connection's event stream, drops
///   them) — which is exactly why `RunSummary.plan` exists as the live
///   path's reconciliation — and the replay path has no such reconciliation at
///   all;
/// * it only covers assistant rows inside the fetched window, so a plan older
///   than that window, or one owned by an explicitly-named `project_id` shared
///   across conversations, is simply not in the events being replayed;
/// * a run in flight has not written its trace yet, so the case this response's
///   `active_run` field was added for — join a conversation mid-turn — is
///   precisely the case with no plan to replay.
///
/// So: refresh the page, open a second tab, attach from a second device, or
/// come back tomorrow, and a half-finished checklist that the model is still
/// being held to renders as nothing at all. The durable file is the fact; this
/// field is it, and it is the last word over anything replay produced.
///
/// # Why both ride on this response instead of their own RPCs
///
/// Opening (or re-opening) a conversation that is *already running* used to
/// hand a client a transcript with no way to learn that more was coming: the
/// `stream.*` frames for that run carry a `run_id` the joiner never saw
/// accepted, so they route to nothing, and the sidebar's re-hydrate is
/// suppressed for exactly as long as the session is running. The joiner sat in
/// front of a frozen transcript for the whole turn — the "two terminals share
/// one thread" case failing silently on the second terminal.
///
/// Both belong on this response rather than beside it because the three facts
/// are one snapshot. A separate call would open a window where a client holds
/// the transcript but not the run (or the reverse), and every window of that
/// kind eventually renders a turn twice or not at all; the same is true of a
/// checklist that arrives a beat after the transcript it annotates. They also
/// cost nothing extra to authorize: this handler has already resolved the
/// session's metadata and passed `visibility::session_visible` before it asks,
/// so both inherit that gate instead of needing one each — no new method to
/// register in `method_visibility`, no new entry in `lane::override_for`, no
/// second existence oracle.
///
/// `run_manager` is `Option` because `chat.history` is registered
/// unconditionally while the run manager is not (`common_handlers.rs`); absent,
/// the field is `null`, which reads as "no live turn to join" — the same
/// honest degradation `ExecutionAdapter::active_run_for_session` makes.
pub async fn handle_history(
    request: JsonRpcRequest,
    session_manager: Arc<dyn SessionStore>,
    run_manager: Option<Arc<crate::gateway::handlers::agent::AgentRunManager>>,
) -> JsonRpcResponse {
    // Parse params
    let params: HistoryParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    // Parse session key
    let session_key = match SessionKey::from_key_string(&params.session_key) {
        Some(k) => k,
        None => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "Invalid session_key format",
            );
        }
    };

    let canonical = session_key.to_key_string();
    let room_scope = if let Some(project_id) = &params.room_project_id {
        let store = crate::projects::ProjectStore::shared();
        let Ok(project) = super::projects::gate_project(&store, request.id.clone(), project_id)
        else {
            return visibility::not_found_response(request.id);
        };
        if project.current_session_key.as_deref() != Some(canonical.as_str()) {
            return visibility::not_found_response(request.id);
        }
        Some(crate::scope::ScopeId::Project(project.id).render())
    } else {
        None
    };
    let meta = match session_manager.get_metadata(&session_key).await {
        Ok(Some(meta))
            if visibility::session_visible(&meta)
                && room_scope
                    .as_ref()
                    .is_none_or(|scope| meta.scope_id.as_ref() == Some(scope)) =>
        {
            Some(meta)
        }
        Ok(None) if room_scope.is_some() => None,
        _ => return visibility::not_found_response(request.id),
    };
    let (read, requested_before) = if let Some(scrollback) = params.scrollback {
        let scrollback: ChatHistoryScrollbackRequest = match serde_json::from_value(scrollback) {
            Ok(value) => value,
            Err(_) => {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    "Invalid scrollback request",
                )
            }
        };
        if params.before.is_some() {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "Cannot combine before with scrollback",
            );
        }
        let limit = params.limit.unwrap_or(SCROLLBACK_MAX_ROWS);
        if !(1..=SCROLLBACK_MAX_ROWS).contains(&limit) {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("Scrollback limit must be between 1 and {SCROLLBACK_MAX_ROWS}"),
            );
        }
        let before_row = match scrollback.before.as_deref() {
            None => None,
            Some(token) => match decode_scrollback_boundary(token, &canonical) {
                Some(row) => Some(row),
                None => {
                    return JsonRpcResponse::error(
                        request.id,
                        INVALID_PARAMS,
                        "Invalid scrollback boundary",
                    )
                }
            },
        };
        (
            HistoryRead::Scrollback { limit, before_row },
            scrollback.before,
        )
    } else {
        // A malformed legacy timestamp still degrades to an unfiltered tail.
        let before = params.before.as_deref().and_then(parse_before);
        (
            HistoryRead::Legacy {
                limit: params.limit,
                before,
            },
            None,
        )
    };

    let queue_controls = chat_queue_controls_available()
        && run_manager
            .as_ref()
            .is_some_and(|rm| rm.supports_chat_queue());
    let Some(meta) = meta else {
        // An authorized empty room never reads orphaned transcript rows.
        let mut result = json!({
            "session_key": canonical, "messages": [], "count": 0, "total": 0,
            "active_run": null, "pending": [], "active_run_elapsed_ms": null,
            "plan": null, "session": null, "queue_controls": queue_controls,
        });
        if matches!(read, HistoryRead::Scrollback { .. }) {
            result["scrollback"] = json!(ChatHistoryScrollbackResponse {
                status: if requested_before.is_none() {
                    ScrollbackStatus::Ready
                } else {
                    ScrollbackStatus::StaleBoundary
                },
                requested_before,
                next_before: None,
            });
        }
        return JsonRpcResponse::success(request.id, result);
    };

    let catalog =
        super::workbench::history_answer_catalog(session_manager.as_ref(), &session_key).await;
    // Capture the original research generation before any page reads.
    let research = catalog
        .as_ref()
        .and_then(|catalog| catalog.history_research());
    // Pin the result before the page read. A finish racing the page must wait
    // for the next refresh, even if it already appears in the event log below.
    let events = crate::session::store::global_session_event_store();
    let outcome = match (
        events.as_ref(),
        crate::gateway::caller_identity::current_session_control_user(),
    ) {
        (Some(store), Some(user)) if requested_before.is_none() && params.before.is_none() => store
            .unread_outcome(&user, &canonical)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "could not read session outcome");
                None
            }),
        _ => None,
    };

    // ONE call for both answers. This used to be two — a `history_len` and
    // then the window — against a store a live run appends to, so the count
    // and the transcript described two different sessions and the client's
    // `total - received` was wrong by whatever landed in between. It was
    // managed with a comment arguing which ORDER made the skew fall the safer
    // way plus a source-level guard pinning that order, and a guard on
    // statement order is satisfiable lexically while being broken semantically
    // (move the count into a helper, call the helper after the window). There
    // is no order here to get wrong, and `SessionStore` no longer offers a
    // second call to reach for.
    match session_manager.history_page(&session_key, read).await {
        Ok(mut page) => {
            let total = page.total;
            let scrollback = page.scrollback.map(|state| {
                let (status, next_before) = match state {
                    ScrollbackRead::StaleBoundary => (ScrollbackStatus::StaleBoundary, None),
                    ScrollbackRead::Ready { next_row: None } => (ScrollbackStatus::Ready, None),
                    ScrollbackRead::Ready {
                        next_row: Some(row),
                    } => match encode_scrollback_boundary(&canonical, &row) {
                        Some(token) => (ScrollbackStatus::Ready, Some(token)),
                        None => (ScrollbackStatus::ContinuationUnavailable, None),
                    },
                };
                ChatHistoryScrollbackResponse {
                    requested_before,
                    next_before,
                    status,
                }
            });
            let page_tool_rows: HashSet<_> = page
                .rows
                .iter()
                .filter(|row| row.role == "tool")
                .filter_map(|row| crate::session::projection::parse_source_seq(&row.id, &canonical))
                .collect();
            let mut tool_calls = HashMap::new();
            // Resolved AFTER the visibility gate above, so it is scoped by the
            // same decision that let the transcript out; a caller who cannot
            // see the session never reaches this line.
            //
            // Looked up by the CANONICAL key (`session_key.to_key_string()`),
            // not by `params.session_key`: the registry is keyed by what
            // `SessionKey::to_key_string` produces, so a caller whose spelling
            // parses but is not byte-identical to canonical would silently get
            // "nothing running" — a miss that looks exactly like an idle
            // session.
            // Same canonical key, same post-gate position, same reason (see the
            // rationale above). Resolved through the one "session → plan"
            // function the prompt layer and the stop verifier also call, so a
            // client and the model can never be told different lists.
            let active_run = run_manager
                .as_ref()
                .and_then(|rm| rm.active_run_for_session(&canonical));
            // How long that run has been going, measured on the server's
            // monotonic clock at this instant. A duration and not a start
            // stamp: a client cannot subtract a timestamp without first
            // answering "whose clock", and across machines that answer is not
            // free. Without it a client joining mid-turn can only count from
            // its own arrival, which understates a turn that has been running
            // for minutes — the working indicator says 3s on a run in its
            // fourth minute, and nothing on screen says the number is a
            // floor.
            //
            // Two lookups, so the run can end between them; that answers
            // `None`, which the client reads as "count from now" and is the
            // behaviour it had before this field existed. The reverse would
            // need the registry to carry timing it does not have.
            let active_run_elapsed_ms = match (run_manager.as_ref(), active_run.as_deref()) {
                (Some(rm), Some(id)) => rm.run_elapsed_ms(id).await,
                _ => None,
            };
            let change =
                match crate::builtin_tools::scratchpad::version::read_committed(&canonical).await {
                    Ok(change) => change,
                    Err(error) => {
                        tracing::warn!(%error, "Session plan read failed");
                        return JsonRpcResponse::error(
                            request.id,
                            INTERNAL_ERROR,
                            "Unable to read the session plan. Retry history.",
                        );
                    }
                };
            // The conversation's own settings — usage mode, exec tier, thinking
            // depth, memory mode, model pin, cumulative tokens, working folder.
            // Same argument as `active_run` and `plan` above, applied to the
            // facts a client's status bar and pills render: they are one
            // snapshot with the transcript, they were already resolved (this is
            // the very `meta` the visibility gate read), and a separate call
            // would open a window in which a client shows a conversation while
            // describing a different one's settings.
            //
            // Before this, no keyed surface reported them at all. A terminal
            // reopened mid-task therefore painted the *install* defaults over a
            // conversation the run loop was still governing by its own stored
            // values — the tier pill under-reporting the gate that was live,
            // the token counter restarting at zero, the model caption naming
            // the default the session had overridden.
            let mut session_snapshot =
                crate::gateway::session_snapshot::snapshot_from_metadata(&meta);
            session_snapshot.recovery =
                crate::gateway::resume_coordinator::recovery_view(&meta).await;
            if let Some(manager) = &run_manager {
                session_snapshot.default_mode = manager.default_session_mode().await;
                if let Some(service) = manager.handoff() {
                    session_snapshot.agent_binding = service.snapshot(&session_key).await;
                }
            }
            // What the newest run did, from the event log this session already
            // keeps — the fact a re-attaching client had no way to learn. A
            // Panel reopened after a crash painted the transcript and said
            // nothing at all about the run that had been cut off mid-tool-call,
            // so the only sign was output that never arrived.
            //
            // `None` on **either** absence — no event store published, or the
            // read failed — because both mean "we did not find out". Neither
            // may decay to a clean answer: a list that renders absence as
            // "fine" hides exactly the sessions this field exists to surface
            // (criterion #8). A row this build cannot decode is not an
            // absence: the log was opened and refused, and the refusal is
            // named under its own tag, as the list face and the doctor name it.
            let mut answers = HashMap::new();
            let selection_access = catalog
                .as_ref()
                .and_then(|catalog| catalog.history_selection_access(&meta));
            let feedback_events;
            let mut feedback_page = None;
            let mut without_reply = None;
            session_snapshot.last_run = match events {
                Some(events_store) => match events_store.load_recovery_events(&session_key).await {
                    Ok(snapshot) => {
                        if let Some(catalog) = &catalog {
                            // Read durable row stamps before the direct-command repair below.
                            let stamps = page
                                .rows
                                .iter()
                                .filter(|m| m.role == "assistant")
                                .filter_map(|m| {
                                    let seq = crate::session::projection::parse_source_seq(
                                        &m.id, &canonical,
                                    )?;
                                    let run = m.metadata.as_ref()?.get("run_id")?.as_str()?;
                                    Some((seq, run))
                                })
                                .collect();
                            answers = answers::history_answers(
                                &snapshot.events,
                                &stamps,
                                catalog.origin.user_id(),
                                &canonical,
                                &catalog.instance,
                            );
                        }
                        without_reply = outcome.as_ref().and_then(|value| {
                            history_outcome_without_reply(
                                &snapshot.events,
                                value,
                                &canonical,
                                &mut page.rows,
                            )
                        });
                        if !page_tool_rows.is_empty() {
                            tool_calls = history_tool_calls(&canonical, &snapshot, &page_tool_rows);
                        }
                        let last = crate::gateway::session_snapshot::last_run_from_recovery_events(
                            &snapshot,
                        );
                        crate::gateway::session_snapshot::apply_run_modes(
                            &mut session_snapshot,
                            &snapshot.events,
                            active_run.as_deref(),
                            &last,
                        );
                        if let (Some(catalog), Some(access), Some(cut)) =
                            (&catalog, selection_access, snapshot.cut.as_ref())
                        {
                            feedback_events = snapshot.events;
                            let feedback = history_feedback::history_feedback(
                                &feedback_events,
                                &page.rows,
                                catalog.origin.user_id(),
                                &canonical,
                                &catalog.instance,
                                access.project.is_some(),
                                |pick| {
                                    (pick.version != 4 || research.is_some())
                                        && catalog.origin.admits_selection_source(pick)
                                },
                            );
                            if !feedback.is_empty() {
                                feedback_page = Some((
                                    access,
                                    (events_store.clone(), *cut, research),
                                    feedback,
                                ));
                            }
                        }
                        Some(last)
                    }
                    Err(crate::session::service::SessionError::UndecodableRecord(u)) => {
                        tracing::warn!(
                            session = %canonical,
                            record = %u,
                            "this session's event log holds a record this build cannot read"
                        );
                        Some(crate::gateway::session_snapshot::last_run_refused(
                            &crate::session::reduction::LogContradiction::from(&u),
                        ))
                    }
                    Err(e) => {
                        tracing::warn!(
                            session = %canonical,
                            error = %e,
                            "could not read the event log for this session's run state"
                        );
                        None
                    }
                },
                None => None,
            };
            let mut chat_messages: Vec<ChatMessage> = page
                .rows
                .into_iter()
                .map(|m| {
                    // Resolved before anything moves out of `m`: the accessor
                    // needs the whole record (the stored unit is ambiguous —
                    // see `MessageRecord::timestamp`).
                    let timestamp = m.rfc3339();
                    let projected_seq =
                        crate::session::projection::parse_source_seq(&m.id, &canonical);
                    let tool_call = projected_seq.and_then(|seq| tool_calls.remove(&seq));
                    let content = crate::session::projection::redact_projected_tool_request(
                        &m.role,
                        m.tool_name.as_deref(),
                        m.content,
                    );
                    // Occupancy was persisted as string-valued metadata (see
                    // `agent_instance::build_message_metadata`), so read every
                    // field as a string and parse the numeric ones back.
                    let meta = m.metadata;
                    let field = |k: &str| meta.as_ref().and_then(|mt| mt.get(k))?.as_str();
                    let author_user_id = field("author_user_id").map(String::from);
                    let source_seq = if m.role == "assistant"
                        || (m.role == "user" && author_user_id.is_some())
                    {
                        projected_seq
                    } else {
                        None
                    };
                    ChatMessage {
                        workspace_feedback: None,
                        answer: None,
                        author_agent_id: (m.role == "assistant")
                            .then(|| field("author_agent_id").map(String::from))
                            .flatten(),
                        message_id: scrollback.is_some().then_some(m.id),
                        source_seq,
                        role: m.role,
                        content,
                        timestamp,
                        run_id: field("run_id").map(String::from),
                        tool_call,
                        context_tokens: field("context_tokens").and_then(|s| s.parse().ok()),
                        context_window: field("context_window").and_then(|s| s.parse().ok()),
                        total_tokens: field("total_tokens").and_then(|s| s.parse().ok()),
                        author_user_id,
                    }
                })
                .collect();

            let count = chat_messages.len();
            // The lane's waiting messages, by the SAME canonical key and at
            // the same post-gate position as `active_run` and `plan` above,
            // and for the same reason: they are one snapshot with the
            // transcript. A client that attached mid-wait never saw the
            // `RunQueued` frames — they fired before its socket existed — so
            // without this it paints "thinking" over a queue it cannot see.
            let pending = crate::gateway::busy_queue::pending_for_caller(&canonical);
            let recoverable_drafts =
                crate::gateway::caller_identity::current_session_control_user()
                    .filter(|_| queue_controls)
                    .map(|owner| {
                        crate::gateway::busy_queue::recovery::summaries(&canonical, &owner)
                    })
                    .unwrap_or_default();
            let mut result = json!({
                    "session_key": params.session_key,
                    "canonical_session_key": canonical,
                    "durable_tool_history": true,
                    "count": count,
                    // Rows in the whole session; `count` is how many of them
                    // this window carries. `null` = a core that predates the
                    // field, or a count that could not be read — both mean
                    // "no answer", not "nothing above".
                    "total": total,
                    "active_run": active_run,
                    "pending": pending,
                    "queue_controls": queue_controls,
                    "recoverable_drafts": recoverable_drafts,
                    // A SIBLING of `active_run`, not a field inside it. That
                    // key is `string | null` on the wire and two clients read
                    // it that way — the TUI's three-way parse keys off its
                    // PRESENCE, the Panel off its value — so widening it into
                    // an object would break both to add one number.
                    "active_run_elapsed_ms": active_run_elapsed_ms,
                    "plan": change.plan,
                    "plan_stamp": change.plan_stamp,
                    "session": session_snapshot,
            });
            if params.context_progress {
                let progress = if let Some(manager) = crate::extension::try_extension_manager() {
                    let fabric = crate::context::fabric::ContextFabric::builder(
                        manager.plugin_registry_handle(),
                    )
                    .handler_resolver(manager.context_handler_resolver())
                    .build();
                    crate::context::compact::progress::recover(&fabric, &session_key).await
                } else {
                    None
                };
                result["context_progress"] = json!(progress);
            }
            if let Some(empty) = without_reply {
                result["outcome"] = json!(outcome);
                if empty {
                    result["outcome_without_reply"] = json!(true);
                }
            }
            if let Some(scrollback) = scrollback {
                result["scrollback"] = json!(scrollback);
            }
            if let Some(observation) = params.run_observation {
                result["run_observation"] =
                    super::observation::observe_runs(&session_key, observation).await;
            }
            if let Some(catalog) = catalog {
                let selections_current = if let Some((access, history, feedback)) = feedback_page {
                    catalog
                        .with_history_selection(
                            session_manager.as_ref(),
                            &session_key,
                            &access,
                            history,
                            feedback,
                            |index, selection| {
                                chat_messages[index].workspace_feedback = Some(selection);
                            },
                        )
                        .await
                } else {
                    false
                };
                if selections_current
                    || catalog
                        .answer_current(session_manager.as_ref(), &session_key)
                        .await
                {
                    result["session_instance"] = json!(catalog.instance);
                    for message in &mut chat_messages {
                        if message.role == "assistant" {
                            message.answer =
                                message.source_seq.and_then(|seq| answers.remove(&seq));
                        }
                    }
                }
            }
            result["messages"] = json!(chat_messages);
            JsonRpcResponse::success(request.id, result)
        }
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to get history: {e}"),
        ),
    }
}

/// Handle chat.clear RPC request
///
/// Clears the chat history for a session.
pub async fn handle_clear(
    request: JsonRpcRequest,
    session_manager: Arc<dyn SessionStore>,
    run_manager: Option<Arc<crate::gateway::handlers::agent::AgentRunManager>>,
) -> JsonRpcResponse {
    // Parse params
    let params: ClearParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    // Parse session key
    let session_key = match SessionKey::from_key_string(&params.session_key) {
        Some(k) => k,
        None => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "Invalid session_key format",
            );
        }
    };

    let meta = match session_manager.get_metadata(&session_key).await {
        Ok(Some(m)) => m,
        Ok(None) => return visibility::not_found_response(request.id),
        Err(_) => return visibility::not_found_response(request.id), // fail closed (GC 3)
    };
    if !visibility::session_visible(&meta) {
        return visibility::not_found_response(request.id); // same error as missing (GC 4)
    }

    debug!(session_key = %params.session_key, "Clearing chat history");

    let _admission = if let Some(runs) = run_manager {
        match runs
            .lock_session_for_clear(&session_key.to_key_string())
            .await
        {
            Ok(permit) => permit,
            Err(_) => {
                return JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    "Failed to stop the active session writer",
                )
            }
        }
    } else {
        None
    };

    // Retire the event log BEFORE the projection. `reset_session` only empties
    // the `messages` table the Panel reads; the model replays `session_events`,
    // so clearing the projection alone would blank the screen while the model
    // still remembers every word. Doing the SSOT first means a later failure
    // leaves recoverable ghost rows on screen rather than a conversation the
    // model secretly still holds.
    let _compression =
        crate::gateway::handoff::guard::retire_compression(session_manager.as_ref(), &session_key)
            .await;
    let retired = match crate::session::store::retire_live_events(&session_key, 1).await {
        Ok(n) => n,
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to clear session event log: {e}"),
            );
        }
    };

    if let Some(projector) = crate::gateway::session_projector::global_message_projector() {
        if projector
            .flush(std::time::Duration::from_secs(5))
            .await
            .is_err()
        {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                "Failed to drain the message projection before clearing history",
            );
        }
    }

    // Clearing the conversation must also clear the `/btw` side session it
    // derives. Not for residue — the key is unchanged, so the side session is
    // still perfectly addressable — but for content: `btw::seed` copies a
    // prefix of THIS transcript into the side session's own event log, so a
    // clear that spares it leaves the user's next `/btw` able to quote back the
    // conversation they just wiped, from inside the conversation they wiped it
    // from. Deliberately not `terminate_session_continuations`: the key stays
    // reachable here, so a running loop/goal is still stoppable and clearing
    // content is no reason to kill it.
    crate::gateway::continuation_lifecycle::retire_side_session(
        &session_key,
        "chat.clear",
        Some(session_manager.clone()),
    );

    match session_manager.reset_session(&session_key).await {
        Ok(cleared) => {
            if let Err(error) = crate::research::purge(&session_key.to_key_string()) {
                return JsonRpcResponse::error(request.id, INTERNAL_ERROR, error);
            }
            JsonRpcResponse::success(
                request.id,
                json!({
                    "session_key": params.session_key,
                    "cleared": cleared || retired > 0,
                    "events_retired": retired,
                }),
            )
        }
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to clear history: {e}"),
        ),
    }
}

/// Handle chat.rewind RPC request.
///
/// Retires every event from `seq` onward, so the live conversation ends just
/// before it. This is the server half of edit-and-resend: the client rewinds to
/// the message it wants to change, then sends the new text through `chat.send`
/// as it would any other message. Rewinding does not run a turn and does not
/// append the replacement — `chat.send` already owns that path, and appending
/// here too would double-write the user message.
pub async fn handle_rewind(
    request: JsonRpcRequest,
    session_manager: Arc<dyn SessionStore>,
    run_manager: Option<Arc<crate::gateway::handlers::agent::AgentRunManager>>,
) -> JsonRpcResponse {
    let params: RewindParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    let session_key = match SessionKey::from_key_string(&params.session_key) {
        Some(k) => k,
        None => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "Invalid session_key format",
            );
        }
    };

    // Seq is 1-based (the first append lands at 1); 0 would be a client bug
    // asking to rewind past the start of the log.
    if params.seq == 0 {
        return JsonRpcResponse::error(request.id, INVALID_PARAMS, "seq must be >= 1");
    }

    let meta = match session_manager.get_metadata(&session_key).await {
        Ok(Some(m)) => m,
        Ok(None) => return visibility::not_found_response(request.id),
        Err(_) => return visibility::not_found_response(request.id), // fail closed (GC 3)
    };
    if !visibility::session_visible(&meta) {
        return visibility::not_found_response(request.id); // same error as missing (GC 4)
    }

    debug!(session_key = %params.session_key, seq = params.seq, "Rewinding chat");

    // A rewind that cut away a `RunFinished` and left its `RunStarted` behind
    // does not corrupt anything — it makes the log SAY a run is still open, and
    // the boot scan believes it: every later boot re-classifies this session
    // `Interrupted`, appends a crash-boundary repair and re-triggers a run the
    // user deleted, forever, because nothing else ever closes that marker. So
    // the retire and the closer that balances it commit as ONE batch.
    let retired = match super::retire_events_and_balance(
        &session_key,
        params.seq,
        run_manager.as_ref(),
    )
    .await
    {
        Ok(n) => n,
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to rewind session event log: {e}"),
            );
        }
    };

    // The `/btw` side session is derived from this conversation and holds a
    // COPY of its transcript: `btw::seed` copied the messages this rewind just
    // discarded into the side session's own event log. Retiring only the main
    // log leaves the side thread holding the discarded messages, so the next
    // side question can still quote the text the user just rewound away —
    // from inside the conversation they rewound it in.
    //
    // The shared lifecycle operation is what retiring a side session means
    // (its transcript, its scratchpad, and the seed cursor that would
    // otherwise keep the copy); it also serialises with an in-flight seed, so
    // a seed that is already running cannot write the discarded transcript
    // back after this point.
    crate::gateway::continuation_lifecycle::retire_side_session_now(
        &session_key,
        "chat.rewind",
        session_manager.as_ref(),
    )
    .await;

    // Realign the Panel's projection with the shortened log by deleting the
    // rows the retired events produced — matched by their source seq, never by
    // row count: `messages` is not a 1:1 image of the live event log (orphan
    // notices and other writers append rows with no source event), so a
    // count-derived ordinal cuts the wrong range.
    match session_manager
        .delete_messages_from_seq(&session_key, params.seq)
        .await
    {
        Ok(removed) => JsonRpcResponse::success(
            request.id,
            json!({
                "session_key": params.session_key,
                "events_retired": retired,
                "messages_removed": removed,
            }),
        ),
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to truncate chat history: {e}"),
        ),
    }
}

/// Handle chat.context_estimate RPC.
///
/// Returns an estimated next-prompt occupancy for sessions that never ran an
/// LLM turn (so the gauge can show `≈N%`). `null` when core can't resolve the
/// session/model — the panel then keeps the gauge hidden (graceful, P7).
///
/// # P1 visibility (KeyChecked)
///
/// This was recorded as "a token-count-only read" and deferred; it is more
/// than that. `used_tokens` is derived from the addressed session's whole
/// event log and `window_tokens` from the model that session is PINNED to
/// (`session_model_handle::get_session_model`), so an ungated caller learns
/// which model another user runs and roughly how much they have said to it.
///
/// The gate is [`visibility::existing_session_is_visible`], not the
/// addressed-key `session_visible` pattern: a session that does not exist yet
/// is the ordinary "the composer is open on a fresh conversation" case the
/// Panel calls this on, and it must keep flowing through to a real estimate
/// rather than becoming a denial.
///
/// A denial reuses this method's OWN `null` — the shape it already returns
/// when core cannot resolve the key at all — rather than an error code that
/// would exist only for denials. The residual, stated rather than implied: a
/// well-formed key that answers `null` tells the caller "not resolvable BY
/// YOU", which is weaker than the `not_found_response` contract elsewhere in
/// this file but is the strongest shape available without fabricating an
/// estimate. It is byte-identical to the malformed-key answer.
pub async fn handle_context_estimate(
    request: JsonRpcRequest,
    orchestrator: Arc<crate::orchestrator::Orchestrator>,
    sessions: Arc<dyn SessionStore>,
) -> JsonRpcResponse {
    let params: EstimateParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let unresolved = |id| JsonRpcResponse::success(id, serde_json::Value::Null);

    // Invalid and invisible sessions both produce a null estimate.
    let Some(session_key) = SessionKey::from_key_string(&params.session_key) else {
        return unresolved(request.id);
    };
    if !visibility::existing_session_is_visible(sessions.as_ref(), &session_key).await {
        return unresolved(request.id);
    }

    match orchestrator.estimate_context(&session_key).await {
        Some(est) => JsonRpcResponse::success(
            request.id,
            json!({
                "used_tokens": est.used_tokens,
                "window_tokens": est.window_tokens,
            }),
        ),
        None => unresolved(request.id),
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `handle_history` answers both of its questions — "here is a window" and
    /// "here is how long the whole conversation is" — with ONE store call.
    ///
    /// It used to make two, and two reads of a store a live run is appending to
    /// describe two different sessions: the client's `total - received` came
    /// out wrong by whatever landed in between. That was managed by arguing
    /// which ORDER made the skew fall the safer way, pinned by a guard that
    /// asserted the count appeared earlier in this function than the window
    /// did. The hole in it is that statement order is not the property: moving
    /// the count into a helper and calling the helper after the window
    /// satisfies the guard and breaks the thing it was protecting.
    ///
    /// So the property asserted here is arity, not order. One read has no order
    /// to get wrong, and `SessionStore` deliberately exposes no second method
    /// (`history_len` is gone) for a caller holding a trait object to reach
    /// for — this is what remains to catch someone reintroducing one on the
    /// concrete type or via a second `get_history`.
    ///
    /// `assert_eq!(reads, 1)` is its own self-check: it fails at zero (the
    /// scanner stopped finding the call and would otherwise pass vacuously) as
    /// well as at two.
    ///
    /// `\r` is stripped first: this repo is checked out CRLF on Windows, and a
    /// scanner that anchors on `\n` finds nothing there while staying green.
    #[test]
    fn the_window_and_the_transcript_length_come_from_one_read() {
        let src = include_str!("chat.rs").replace('\r', "");
        let start = src
            .find("pub async fn handle_history(")
            .expect("handle_history moved; this guard no longer scans it");
        // End at the function's closing brace in column 0 — the syntactic end
        // of the unit being scanned, not a line count, so an edit inside the
        // body cannot slide the window off it.
        let body_end = src[start..]
            .find("\n}\n")
            .expect("handle_history has no column-0 closing brace");
        // Comment lines are dropped before anything is matched: a scanner
        // judges CODE, and the prose inside this very function names both
        // `history_len` and `history_page` while explaining why there is now
        // one read. (Caught by this guard failing on its own first run.)
        let body: String = src[start..start + body_end]
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        let body = body.as_str();

        let reads = body.matches(".history_page(").count();
        assert_eq!(
            reads, 1,
            "handle_history makes {reads} calls to `history_page`, not 1. The \
             window and the transcript's length have to come from the same \
             read: they are two answers about a session a live run is \
             appending to, and two reads answer about two different sessions."
        );

        for second_read in ["history_len", "history_total", ".get_history("] {
            assert!(
                !body.contains(second_read),
                "handle_history reads the transcript a second time via \
                 `{second_read}`. Everything it needs comes back from the one \
                 `history_page` call; a second read reintroduces the skew \
                 between the count and the window that this shape removed."
            );
        }
    }

    /// End-to-end over the handler: `chat.history` must report how long the
    /// whole transcript is, not just how long the slice it served is.
    ///
    /// Asserted through `handle_history` rather than on `history_len` alone,
    /// because the failure this guards against is not a wrong count — it is
    /// the field quietly not reaching the wire, which no store-level test can
    /// see. A client that receives no `total` falls back to guessing from the
    /// page length, and that guess cannot tell a truncated transcript from a
    /// complete one of exactly `limit` rows.
    #[tokio::test]
    async fn history_reports_the_whole_transcript_alongside_the_window_it_serves() {
        use crate::gateway::router::SessionKey;
        use crate::gateway::session_store::file_backend::{
            FileSessionStore, FileSessionStoreConfig,
        };
        use crate::gateway::session_store::types::MessageRecord;
        use crate::sync_primitives::Arc;

        let temp = tempfile::TempDir::new().unwrap();
        let store: Arc<dyn SessionStore> = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: temp.path().to_path_buf(),
                ..Default::default()
            })
            .unwrap(),
        );
        let key = SessionKey::main("history-total");
        store.get_or_create(&key).await.unwrap();
        for ts in 1..=5i64 {
            store
                .append_message(
                    &key,
                    MessageRecord {
                        id: format!("m{ts}"),
                        role: "user".into(),
                        content: format!("message {ts}"),
                        timestamp: ts,
                        metadata: None,
                        input_tokens: 0,
                        output_tokens: 0,
                        tool_call_id: None,
                        tool_name: None,
                    },
                )
                .await
                .unwrap();
        }

        let request = JsonRpcRequest {
            jsonrpc: "2.0".into(),
            method: "chat.history".into(),
            params: Some(json!({
                "session_key": key.to_key_string(),
                "limit": 2,
            })),
            id: Some(json!(1)),
        };
        let response = handle_history(request, store, None).await;
        let result = response.result.expect("history succeeds");

        assert_eq!(
            result["count"], 2,
            "the window is the limit the caller asked for"
        );
        assert_eq!(
            result["total"], 5,
            "and `total` is the session, not the window — this is the field a \
             client needs to know its transcript has a beginning it was not sent"
        );
        let messages = result["messages"].as_array().expect("messages array");
        assert_eq!(
            messages[0]["content"], "message 4",
            "the window kept is the TRAILING one, which is why the beginning \
             is the part that goes missing"
        );

        // The reconciliation the clients cannot perform on themselves.
        // `interfaces/cli` and `interfaces/tui` may not depend on `alephcore`,
        // so their copy of these keys has nothing to disagree with — this
        // crate depends on both sides and is the only place the shared
        // contract can be held against a REAL response rather than against a
        // literal written next to the assertion.
        let window: aleph_protocol::session_thread::HistoryWindow =
            serde_json::from_value(result.clone()).expect(
                "the response must deserialize into the shape every thin \
                 client reads it with; a rename here is this test going red, \
                 not a CLI column quietly describing something else",
            );
        assert_eq!(window.count, 2);
        assert_eq!(window.total, Some(5));
        assert_eq!(
            window.above(),
            Some(3),
            "three rows the caller was not sent — the number `aleph chat \
             history --limit 2` has to print instead of calling the window the \
             total"
        );
        assert_eq!(window.is_complete(), Some(false));
    }

    async fn scrollback_file_fixture(
        temp: &tempfile::TempDir,
        ids: &[&str],
    ) -> (Arc<dyn SessionStore>, SessionKey) {
        use crate::gateway::session_store::file_backend::{
            FileSessionStore, FileSessionStoreConfig,
        };
        use crate::gateway::session_store::types::MessageRecord;

        let store: Arc<dyn SessionStore> = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: temp.path().to_path_buf(),
                ..Default::default()
            })
            .unwrap(),
        );
        let key = SessionKey::main("scrollback-wire");
        store.get_or_create(&key).await.unwrap();
        for (i, id) in ids.iter().enumerate() {
            store
                .append_message(
                    &key,
                    MessageRecord {
                        id: (*id).into(),
                        role: "user".into(),
                        content: format!("message {i}"),
                        timestamp: 1_700_000_000 + i as i64,
                        metadata: None,
                        input_tokens: 0,
                        output_tokens: 0,
                        tool_call_id: None,
                        tool_name: None,
                    },
                )
                .await
                .unwrap();
        }
        (store, key)
    }

    async fn history_response(
        store: &Arc<dyn SessionStore>,
        params: serde_json::Value,
    ) -> JsonRpcResponse {
        handle_history(
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                method: "chat.history".into(),
                params: Some(params),
                id: Some(json!(1)),
            },
            store.clone(),
            None,
        )
        .await
    }

    #[tokio::test]
    async fn chat_history_exposes_the_sequence_of_canonical_assistant_projections() {
        use crate::gateway::session_store::types::MessageRecord;
        use crate::session::projection::row_id;

        let temp = tempfile::tempdir().unwrap();
        let (store, key) = scrollback_file_fixture(&temp, &[]).await;
        let canonical = key.to_key_string();
        for (index, (role, id)) in [
            ("assistant", row_id(&canonical, 7)),
            ("assistant", row_id("agent:other:main", 8)),
            ("assistant", "legacy-assistant".into()),
            ("user", row_id(&canonical, 10)),
        ]
        .into_iter()
        .enumerate()
        {
            store
                .append_message(
                    &key,
                    MessageRecord {
                        id,
                        role: role.into(),
                        content: format!("row {index}"),
                        timestamp: 1_700_000_000 + index as i64,
                        metadata: None,
                        input_tokens: 0,
                        output_tokens: 0,
                        tool_call_id: None,
                        tool_name: None,
                    },
                )
                .await
                .unwrap();
        }
        let response = history_response(&store, json!({"session_key": canonical})).await;
        let result = response.result.unwrap();
        let rows = result["messages"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        let projected = rows.iter().find(|row| row["content"] == "row 0").unwrap();
        assert_eq!(projected["source_seq"], 7);
        assert!(projected.get("run_id").is_none());
        assert!(rows.iter().all(|row| row.get("message_id").is_none()));
        assert!(rows
            .iter()
            .filter(|row| row["content"] != "row 0")
            .all(|row| row.get("source_seq").is_none()));
    }

    #[tokio::test]
    async fn chat_history_scrollback_wire_is_exclusive_and_only_opt_in() {
        let temp = tempfile::tempdir().unwrap();
        let (store, key) = scrollback_file_fixture(&temp, &["m-first", "m-last"]).await;
        let canonical = key.to_key_string();
        let tail = history_response(
            &store,
            json!({
                "session_key": canonical, "limit": 1, "scrollback": {}
            }),
        )
        .await
        .result
        .unwrap();
        assert_eq!(tail["scrollback"]["status"], "ready");
        assert_eq!(
            tail["scrollback"]["requested_before"],
            serde_json::Value::Null
        );
        assert_eq!(tail["messages"][0]["message_id"], "m-last");
        assert!(tail.get("context_progress").is_none());
        let requested = history_response(
            &store,
            json!({
                "session_key": canonical, "context_progress": true,
            }),
        )
        .await
        .result
        .unwrap();
        assert!(requested.get("context_progress").is_some());
        let next = tail["scrollback"]["next_before"].as_str().unwrap();
        let older = history_response(&store, json!({
            "session_key": "agent:Scrollback-Wire:main", "limit": 1, "scrollback": {"before": next}
        })).await.result.unwrap();
        assert_eq!(
            older["scrollback"],
            json!({"status": "ready", "requested_before": next, "next_before": null})
        );
        assert_eq!(older["count"], 1);
        assert_eq!(older["session_key"], "agent:Scrollback-Wire:main");
        assert_eq!(older["canonical_session_key"], "agent:scrollback-wire:main");
        assert_eq!(older["messages"][0]["message_id"], "m-first");

        let legacy = history_response(
            &store,
            json!({
                "session_key": canonical, "before": tail["messages"][0]["timestamp"]
            }),
        )
        .await
        .result
        .unwrap();
        assert!(legacy.get("scrollback").is_none());
        assert_eq!(
            legacy["messages"],
            json!([{"role": "user", "content": "message 0", "timestamp": "2023-11-14T22:13:20+00:00"}])
        );
        let malformed_legacy = history_response(
            &store,
            json!({
                "session_key": canonical, "before": "not a timestamp"
            }),
        )
        .await
        .result
        .unwrap();
        assert_eq!(malformed_legacy["count"], 2);
        // Apart from the opt-in fields, history serves the same payload.
        let mut older = older;
        older["session_key"] = json!(canonical);
        older.as_object_mut().unwrap().remove("scrollback");
        older["messages"][0]
            .as_object_mut()
            .unwrap()
            .remove("message_id");
        assert_eq!(older, legacy);

        store.truncate_messages(&key, 0).await.unwrap();
        let stale = history_response(
            &store,
            json!({
                "session_key": canonical, "scrollback": {"before": next}
            }),
        )
        .await
        .result
        .unwrap();
        assert_eq!(stale["messages"], json!([]));
        assert_eq!(
            stale["scrollback"],
            json!({"status": "stale_boundary", "requested_before": next, "next_before": null})
        );
        let empty = history_response(
            &store,
            json!({
                "session_key": canonical, "limit": 200, "scrollback": {}
            }),
        )
        .await
        .result
        .unwrap();
        assert_eq!(empty["messages"], json!([]));
        assert_eq!(
            empty["scrollback"],
            json!({"status": "ready", "requested_before": null, "next_before": null})
        );
    }

    #[tokio::test]
    async fn chat_history_scrollback_rejects_invalid_limits_and_tokens() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

        let temp = tempfile::tempdir().unwrap();
        let (store, key) = scrollback_file_fixture(&temp, &[]).await;
        let canonical = key.to_key_string();
        let foreign =
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&(1, "agent:foreign:main", "m1")).unwrap());
        let wrong_version =
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&(2, &canonical, "m1")).unwrap());
        for mut params in [
            json!({"limit": 0, "scrollback": {}}),
            json!({"limit": 201, "scrollback": {}}),
            json!({"before": "malformed legacy stamp", "scrollback": {}}),
            json!({"scrollback": {"before": "bad="}}),
            json!({"scrollback": {"before": "A".repeat(4097)}}),
            json!({"scrollback": {"before": foreign}}),
            json!({"scrollback": {"before": wrong_version}}),
        ] {
            params["session_key"] = json!(canonical);
            let response = history_response(&store, params).await;
            assert!(response.result.is_none());
            assert_eq!(response.error.unwrap().code, INVALID_PARAMS);
        }
    }

    #[tokio::test]
    async fn chat_history_scrollback_defaults_to_200_without_capping_legacy_history() {
        let temp = tempfile::tempdir().unwrap();
        let ids = (0..201).map(|i| format!("m{i}")).collect::<Vec<_>>();
        let ids = ids.iter().map(String::as_str).collect::<Vec<_>>();
        let (store, key) = scrollback_file_fixture(&temp, &ids).await;
        let tail = history_response(
            &store,
            json!({
                "session_key": key.to_key_string(), "scrollback": {}
            }),
        )
        .await
        .result
        .unwrap();
        assert_eq!(tail["count"], 200);
        assert_eq!(tail["total"], 201);
        assert_eq!(tail["messages"][0]["message_id"], "m1");
        assert!(tail["scrollback"]["next_before"].is_string());
        let legacy = history_response(&store, json!({"session_key": key.to_key_string()}))
            .await
            .result
            .unwrap();
        assert_eq!(legacy["count"], 201);
        assert!(legacy.get("scrollback").is_none());
    }

    #[tokio::test]
    async fn chat_history_scrollback_keeps_rows_when_the_boundary_exceeds_budget() {
        let temp = tempfile::tempdir().unwrap();
        let huge_id = format!("legacy-{}", "x".repeat(4096));
        let (store, key) = scrollback_file_fixture(&temp, &["first", &huge_id]).await;
        let tail = history_response(
            &store,
            json!({
                "session_key": key.to_key_string(), "limit": 1, "scrollback": {}
            }),
        )
        .await
        .result
        .unwrap();
        assert_eq!(tail["messages"][0]["message_id"], huge_id);
        assert_eq!(tail["messages"][0]["content"], "message 1");
        assert_eq!(
            tail["scrollback"],
            json!({"status": "continuation_unavailable", "requested_before": null, "next_before": null})
        );
    }

    /// The wire contract Panel Stop depends on. An older client that sends only
    /// `run_id` must still parse (the field is optional), and a client that
    /// scopes the stop must have its session key actually arrive — this is the
    /// half that reaches `busy_queue::purge`.
    #[test]
    fn abort_params_carry_the_session_to_purge_and_stay_backward_compatible() {
        let scoped: AbortParams =
            serde_json::from_value(json!({"run_id": "run-1", "session_key": "agent:main:main"}))
                .unwrap();
        assert_eq!(scoped.session_key.as_deref(), Some("agent:main:main"));

        let legacy: AbortParams = serde_json::from_value(json!({"run_id": "run-1"})).unwrap();
        assert!(legacy.session_key.is_none());
        assert!(!legacy.run_only);

        let positional: AbortParams =
            serde_json::from_value(json!(["run-1", "agent:main:main"])).unwrap();
        assert_eq!(positional.session_key.as_deref(), Some("agent:main:main"));
        assert!(!positional.run_only);
    }

    /// Stop must empty the lane, not just cancel the run. Asserts the effect at
    /// the consumer — the tickets are marked, so `deliver_with_ticket` bails
    /// before attempting — rather than that `purge` was called.
    #[test]
    fn a_session_scoped_abort_abandons_everything_waiting_on_that_session() {
        use crate::gateway::busy_queue;
        let session = "abort-test:purges-the-lane";
        let waiting =
            busy_queue::register(session, 8, "queued-1").expect("lane has room for the first");
        let behind =
            busy_queue::register(session, 8, "queued-2").expect("lane has room for the second");

        let dropped = busy_queue::purge(session);

        assert_eq!(dropped, 2, "both waiting messages are reported to the user");
        assert!(
            waiting.is_cancelled() && behind.is_cancelled(),
            "a purged ticket must read as cancelled to its own waiter, which is \
             what stops it being delivered once the cancel frees the slot"
        );
    }

    /// Stop means the whole conversation, including the `/btw` side lane.
    ///
    /// The test above could not see this: it registers both tickets on ONE
    /// invented key, so "purges the conversation" and "purges one key" are
    /// indistinguishable to it. Here the second ticket is registered on the
    /// key `busy_queue::register_run` actually derives for a side question —
    /// the lane the addressed key cannot reach.
    ///
    /// Asserted at the consumer (the ticket reads cancelled to its own
    /// waiter), because that is what stops it being delivered when
    /// `cancel_session` frees the slot.
    #[test]
    fn an_abort_drops_the_side_question_lane_too_not_just_the_addressed_one() {
        use crate::gateway::{btw, busy_queue};

        let main =
            SessionKey::from_key_string("agent:btw-abort-test:main").expect("canonical key parses");
        let side = btw::side_session_of(&main).expect("a main key has a side lane");
        assert_ne!(
            side.to_key_string(),
            main.to_key_string(),
            "precondition: the side lane really is a different key, or this \
             test would pass for the wrong reason"
        );

        let on_main = busy_queue::register(&main.to_key_string(), 8, "queued-main")
            .expect("main lane has room");
        let on_side = busy_queue::register(&side.to_key_string(), 8, "queued-btw")
            .expect("side lane has room");

        // The production function `handle_abort` calls — NOT a restatement of
        // it. Restating the expression here would make this test pass for
        // whatever `handle_abort` happens to do; calling it makes reverting
        // the fix turn this test red.
        let dropped = super::purge_conversation_lanes(&main);

        assert_eq!(
            dropped, 2,
            "both lanes must be reported; a receipt of 1 (or 0) tells the user \
             nothing was queued while a side question is still waiting"
        );
        assert!(
            on_main.is_cancelled(),
            "the addressed lane must still be purged"
        );
        assert!(
            on_side.is_cancelled(),
            "the /btw side lane survived Stop: cancel_session will cancel the \
             running side run, and that release wakes this ticket into a full \
             turn after the user pressed Stop"
        );
    }

    /// The purge must be keyed on the parsed `SessionKey`, not on the raw
    /// string the client sent: tickets are registered under
    /// `to_key_string()`, so any accepted form that does not round-trip
    /// byte-for-byte would purge an empty lane and still answer success.
    #[test]
    fn the_abort_purge_is_keyed_on_the_canonical_form_of_the_session_key() {
        let src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/gateway/handlers/chat.rs"
        ))
        .expect("this file is readable from its own test");
        let production = crate::utils::source_scan::production_prefix(&src);
        let stripped = crate::utils::source_scan::strip_comment_lines(&production);
        // Whitespace removed, because rustfmt decides where this expression
        // wraps and that decision is not the property under test. A guard
        // pinned to the incidental line breaks goes red on a reformat while
        // the behaviour it names is untouched — and a reader then learns to
        // ignore it.
        let code: String = stripped.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(
            code.contains("parsed_session_key.as_ref().map_or(0,purge_conversation_lanes)"),
            "handle_abort must purge from the parsed SessionKey via \
             `purge_conversation_lanes`; purging `params.session_key` directly \
             re-derives the lane key from the client's string instead of from \
             the form tickets are stored under"
        );
        assert!(
            code.contains("btw::side_session_of(session)"),
            "purge_conversation_lanes must reach the /btw side lane, the way \
             `inbound_router::command_handler::handle_stop` does"
        );
        assert!(
            !code.contains("map_or(0,crate::gateway::busy_queue::purge)"),
            "handle_abort must not purge the client's raw session_key string: \
             that is the single-lane form this replaced"
        );
    }

    #[test]
    fn test_send_params_deserialization() {
        let json = json!({
            "message": "Hello, world!",
            "session_key": "agent:main:main",
            "stream": true,
            "run_only": true
        });

        let ChatSendParams {
            agent: params,
            run_only,
            ..
        } = serde_json::from_value(json).unwrap();
        assert!(run_only);
        assert_eq!(params.input, "Hello, world!");
        assert_eq!(params.session_key, Some("agent:main:main".to_string()));
        assert!(params.stream);
        assert!(params.thinking.is_none());
    }

    #[test]
    fn test_send_params_defaults() {
        for json in [
            json!({"message": "Test"}),
            json!({"message": "Test", "run_only": false}),
        ] {
            let ChatSendParams {
                agent: params,
                run_only,
                ..
            } = serde_json::from_value(json).unwrap();
            assert!(!run_only);
            assert_eq!(params.input, "Test");
            assert!(params.session_key.is_none());
            assert!(params.channel.is_none());
            assert!(params.stream);
            assert!(params.thinking.is_none());
        }
    }

    #[test]
    fn chat_send_queue_controls_are_named_and_validate_the_observed_run() {
        for (value, mode, valid) in [
            (
                json!({"message": "draft", "queue_mode": "queue"}),
                Some(ChatQueueMode::Queue),
                true,
            ),
            (
                json!({"message": "", "queue_mode": "queue"}),
                Some(ChatQueueMode::Queue),
                false,
            ),
            (
                json!({"message": "", "queue_mode": "queue", "attachments": [
                    {"name": "notes.txt", "mime_type": "text/plain", "data": "bm90ZXM="}
                ]}),
                Some(ChatQueueMode::Queue),
                true,
            ),
            (
                json!({"message": "", "queue_mode": "force_insert"}),
                Some(ChatQueueMode::ForceInsert),
                true,
            ),
            (
                json!({"message": "draft", "queue_mode": "force_insert", "interrupt_run_id": "run"}),
                Some(ChatQueueMode::ForceInsert),
                true,
            ),
            (
                json!({"message": "draft", "queue_mode": "force_insert", "interrupt_run_id": "  "}),
                Some(ChatQueueMode::ForceInsert),
                false,
            ),
            (
                json!({"message": "draft", "interrupt_run_id": "run"}),
                None,
                false,
            ),
        ] {
            let params: ChatSendParams = serde_json::from_value(value).unwrap();
            assert_eq!(params.queue_mode, mode);
            assert_eq!(params.validate_queue_params().is_ok(), valid);
        }
        assert!(serde_json::from_value::<ChatSendParams>(
            json!({"message": "draft", "queue_mode": "unknown"})
        )
        .is_err());
    }

    #[test]
    fn test_send_response_serialization() {
        let response = SendResponse {
            run_id: "run-123".to_string(),
            session_key: "agent:main:main".to_string(),
            streaming: true,
        };

        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(json["run_id"], "run-123");
        assert_eq!(json["session_key"], "agent:main:main");
        assert_eq!(json["streaming"], true);
    }

    #[test]
    fn test_abort_params_deserialization() {
        let json = json!({
            "run_id": "run-456"
        });

        let params: AbortParams = serde_json::from_value(json).unwrap();
        assert_eq!(params.run_id, "run-456");
    }

    #[test]
    fn activity_waits_for_the_exact_stamped_reply_on_the_page() {
        use crate::session::events::{MessageContent, RunOutcome, SessionEventRecord};
        let turn_id = uuid::Uuid::new_v4();
        let events = [
            SessionEvent::RunStarted {
                workspace_evidence: None,
                run_id: "rename".into(),
                at: 1,
                project_root: None,
                envelope: None,
                telecom_provenance: Default::default(),
            },
            SessionEvent::ToolError {
                turn_id,
                call_id: "command".into(),
                error: "failed".into(),
                delivery_unavailable: false,
                at: 2,
            },
            SessionEvent::AssistantMessage {
                turn_id,
                content: MessageContent {
                    text: "Activity".into(),
                    blocks: vec![],
                    thinking: None,
                    thinking_signature: None,
                },
                usage: None,
                at: 2,
                model: None,
                model_provider: None,
                model_generation: None,
            },
            SessionEvent::RunFinished {
                run_id: "rename".into(),
                outcome: RunOutcome::Errored,
                at: 2,
            },
            SessionEvent::AssistantRunMeta {
                answer: None,
                turn_id: uuid::Uuid::new_v4(),
                run_id: "rename".into(),
                author_agent_id: None,
                context_tokens: None,
                context_window: None,
                total_tokens: None,
                cost_usd: None,
                cost_coverage: None,
                model: None,
                model_provider: None,
                at: 2,
            },
        ];
        let log: Vec<_> = events
            .into_iter()
            .enumerate()
            .map(|(i, event)| SessionEventRecord {
                seq: i as u64 + 1,
                created_at_ms: 2,
                event,
            })
            .collect();
        let result = aleph_protocol::SessionOutcome {
            kind: aleph_protocol::OutcomeKind::Failed,
            result: aleph_protocol::OutcomeRef {
                generation: "live".into(),
                run_id: "rename".into(),
                seq: "4".into(),
            },
        };
        use crate::gateway::session_store::types::MessageRecord;
        for (key, seq, role, text, metadata, visible) in [
            ("s", 3, "assistant", "Activity", None, true),
            (
                "s",
                3,
                "assistant",
                "Activity",
                Some(json!({"run_id":"rename"})),
                true,
            ),
            (
                "s",
                3,
                "assistant",
                "Activity",
                Some(json!({"run_id":"other"})),
                false,
            ),
            (
                "s",
                3,
                "assistant",
                "Activity",
                Some(json!({"run_id":null})),
                false,
            ),
            ("s", 3, "assistant", "Other", None, false),
            ("s", 3, "user", "Activity", None, false),
            ("s", 1, "assistant", "Activity", None, false),
            ("t", 3, "assistant", "Activity", None, false),
        ] {
            let mut rows = [MessageRecord {
                id: crate::session::projection::row_id(key, seq),
                role: role.into(),
                content: text.into(),
                timestamp: 2,
                metadata: metadata.clone(),
                input_tokens: 0,
                output_tokens: 0,
                tool_call_id: None,
                tool_name: None,
            }];
            if visible && metadata.is_none() {
                for fault in 0..3 {
                    let mut bad = log.clone();
                    match fault {
                        0 => bad[4].seq += 1,
                        1 => {
                            if let SessionEvent::RunStarted { run_id, .. } = &mut bad[0].event {
                                *run_id = "other".into();
                            }
                        }
                        _ => {
                            if let SessionEvent::RunFinished { at, .. } = &mut bad[3].event {
                                *at += 1;
                            }
                        }
                    }
                    assert_eq!(
                        history_outcome_without_reply(&bad, &result, "s", &mut rows),
                        None
                    );
                    assert!(rows[0].metadata.is_none());
                }
                let mut success = log.clone();
                success[1].event = SessionEvent::ToolResult {
                    turn_id,
                    call_id: "command".into(),
                    at: 2,
                    output: ToolOutput {
                        value: json!({}),
                        metadata: Default::default(),
                    },
                };
                if let SessionEvent::RunFinished { outcome, .. } = &mut success[3].event {
                    *outcome = RunOutcome::Completed;
                }
                let mut done = result.clone();
                done.kind = aleph_protocol::OutcomeKind::Completed;
                let mut first = rows.clone();
                assert_eq!(
                    history_outcome_without_reply(&success, &done, "s", &mut first),
                    Some(false)
                );
                assert_eq!(first[0].metadata, Some(json!({"run_id":"rename"})));
            }
            assert_eq!(
                history_outcome_without_reply(&log, &result, "s", &mut rows),
                visible.then_some(false)
            );
            assert_eq!(
                rows[0].metadata,
                if visible {
                    Some(json!({"run_id":"rename"}))
                } else {
                    metadata
                }
            );
        }
        assert_eq!(
            history_outcome_without_reply(&log, &result, "s", &mut []),
            None
        );
        assert_eq!(
            history_outcome_without_reply(&log[..4], &result, "s", &mut []),
            Some(false)
        );
    }

    #[test]
    fn activity_only_standalone_abandonment_proves_no_reply_without_an_opener() {
        use crate::session::events::{RunOutcome, SessionEventRecord};
        let run_id = format!("abandoned-{}", uuid::Uuid::new_v4());
        let result = aleph_protocol::SessionOutcome {
            kind: aleph_protocol::OutcomeKind::Failed,
            result: aleph_protocol::OutcomeRef {
                generation: "live".into(),
                run_id: run_id.clone(),
                seq: "1".into(),
            },
        };
        for (outcome, expected) in [(RunOutcome::Errored, false), (RunOutcome::Abandoned, true)] {
            let end = SessionEventRecord {
                seq: 1,
                created_at_ms: 1,
                event: SessionEvent::RunFinished {
                    run_id: run_id.clone(),
                    outcome,
                    at: 1,
                },
            };
            assert_eq!(
                history_outcome_without_reply(&[end], &result, "s", &mut []),
                Some(expected)
            );
        }
    }

    #[test]
    fn test_history_params_deserialization() {
        let json = json!({
            "session_key": "agent:main:main",
            "limit": 50,
            "before": "2024-01-01T00:00:00Z"
        });

        let params: HistoryParams = serde_json::from_value(json).unwrap();
        assert_eq!(params.session_key, "agent:main:main");
        assert_eq!(params.limit, Some(50));
        assert_eq!(params.before, Some("2024-01-01T00:00:00Z".to_string()));
    }

    /// Every spelling a client could plausibly send has to name the SAME
    /// instant — including a bare millisecond number, because half the rows on
    /// a real install are stamped that way and echoing one back is the obvious
    /// thing for a script to do. Read as seconds, `1609459200000` is the year
    /// 52975, i.e. a cursor that admits the entire transcript.
    #[test]
    fn every_cursor_spelling_names_the_same_instant() {
        // 2021-01-01T00:00:00Z == 1609459200 s == 1609459200000 ms.
        let expected = chrono::DateTime::from_timestamp(1_609_459_200, 0);
        assert_eq!(parse_before("1609459200"), expected);
        assert_eq!(parse_before("2021-01-01T00:00:00Z"), expected);
        assert_eq!(parse_before("1609459200000"), expected);
        // The endpoint serves RFC 3339 with an offset; echoing that back must
        // land on the same instant, not on a local-time reading of it.
        assert_eq!(parse_before("2021-01-01T08:00:00+08:00"), expected);
        // Surrounding whitespace is tolerated.
        assert_eq!(parse_before("  1609459200  "), expected);
    }

    #[test]
    fn test_parse_before_rejects_garbage_and_empty() {
        assert_eq!(parse_before(""), None);
        assert_eq!(parse_before("   "), None);
        assert_eq!(parse_before("not-a-timestamp"), None);
    }

    #[test]
    fn test_history_params_minimal() {
        let json = json!({
            "session_key": "agent:main:main"
        });

        let params: HistoryParams = serde_json::from_value(json).unwrap();
        assert_eq!(params.session_key, "agent:main:main");
        assert!(params.limit.is_none());
        assert!(params.before.is_none());
    }

    #[test]
    fn test_clear_params_deserialization() {
        let json = json!({
            "session_key": "agent:main:main"
        });

        let params: ClearParams = serde_json::from_value(json).unwrap();
        assert_eq!(params.session_key, "agent:main:main");
    }

    #[test]
    fn test_rewind_params_deserialization() {
        let json = json!({
            "session_key": "agent:main:main",
            "seq": 7
        });

        let params: RewindParams = serde_json::from_value(json).unwrap();
        assert_eq!(params.session_key, "agent:main:main");
        assert_eq!(params.seq, 7);
    }

    #[test]
    fn test_chat_message_serialization() {
        let message = ChatMessage {
            workspace_feedback: None,
            answer: None,
            message_id: None,
            source_seq: None,
            role: "assistant".to_string(),
            content: "Hello!".to_string(),
            timestamp: "2024-01-01T12:00:00Z".to_string(),
            run_id: Some("run-789".to_string()),
            tool_call: None,
            context_tokens: Some(42_000),
            context_window: Some(200_000),
            total_tokens: Some(55_000),
            author_user_id: None,
            author_agent_id: None,
        };

        let json = serde_json::to_value(&message).unwrap();
        assert_eq!(json["role"], "assistant");
        assert_eq!(json["content"], "Hello!");
        assert_eq!(json["timestamp"], "2024-01-01T12:00:00Z");
        assert_eq!(json["run_id"], "run-789");
        assert_eq!(json["context_tokens"], 42_000);
        assert_eq!(json["context_window"], 200_000);
        assert_eq!(json["total_tokens"], 55_000);
    }

    #[test]
    fn test_chat_message_without_run_id() {
        let message = ChatMessage {
            workspace_feedback: None,
            answer: None,
            message_id: None,
            source_seq: None,
            role: "user".to_string(),
            content: "Hi".to_string(),
            timestamp: "2024-01-01T12:00:00Z".to_string(),
            run_id: None,
            tool_call: None,
            context_tokens: None,
            context_window: None,
            total_tokens: None,
            author_user_id: None,
            author_agent_id: None,
        };

        let json = serde_json::to_value(&message).unwrap();
        assert_eq!(json["role"], "user");
        // Absent occupancy + run_id must be omitted, not serialized as null.
        let obj = json.as_object().unwrap();
        assert!(!obj.contains_key("run_id"));
        assert!(!obj.contains_key("context_tokens"));
        assert!(!obj.contains_key("context_window"));
        assert!(!obj.contains_key("total_tokens"));
    }

    #[test]
    fn history_metadata_string_occupancy_parses_into_typed_fields() {
        // Mirrors the persisted shape: occupancy stored as STRING metadata
        // (HashMap<String,String>-safe). `handle_history` parses them back.
        let meta = json!({
            "run_id": "r1",
            "context_tokens": "42000",
            "context_window": "200000",
            "total_tokens": "55000",
        });
        let field = |k: &str| meta.get(k).and_then(|v| v.as_str());
        assert_eq!(field("run_id").map(String::from), Some("r1".to_string()));
        assert_eq!(
            field("context_tokens").and_then(|s| s.parse::<u32>().ok()),
            Some(42_000)
        );
        assert_eq!(
            field("context_window").and_then(|s| s.parse::<u32>().ok()),
            Some(200_000)
        );
        assert_eq!(
            field("total_tokens").and_then(|s| s.parse::<u64>().ok()),
            Some(55_000)
        );
    }

    #[test]
    fn estimate_params_parses_session_key() {
        let v = serde_json::json!({ "session_key": "main:agentA" });
        let p: super::EstimateParams = serde_json::from_value(v).unwrap();
        assert_eq!(p.session_key, "main:agentA");
    }

    /// P1 visibility chokepoint — pinned per task-6-brief.md Step 1.
    /// `chat.history` / `chat.clear` / `chat.rewind` are not literally named
    /// in the brief's file list (only `chat.send`/`chat.abort` are), but they
    /// are session-addressed handlers in this same file, already carrying a
    /// `SessionStore`, with the identical unguarded pattern — leaving them
    /// open would make the `sessions.history` fix moot (same content,
    /// reachable through a sibling method). Guarded here as an in-scope
    /// extension of the same chokepoint, not a separate task.
    mod visibility_guards {
        use super::*;
        use crate::gateway::caller_identity::CALLER_USER;
        use crate::gateway::event_emitter::EventEmitter;
        use crate::gateway::execution_engine::{ExecutionError, RunRequest, RunStatus};
        use crate::gateway::protocol::RESOURCE_NOT_FOUND;
        use crate::gateway::session_manager::{SessionManager, SessionManagerConfig};
        use crate::gateway::{
            AgentInstance, AgentRegistry, AgentRouter, ExecutionAdapter, GatewayEventBus,
        };
        use crate::scope::{with_scope, ScopeAttribution};
        use std::sync::{Mutex, MutexGuard};
        use tokio_util::sync::CancellationToken;

        fn store(temp: &tempfile::TempDir) -> Arc<dyn SessionStore> {
            Arc::new(
                SessionManager::new(SessionManagerConfig {
                    db_path: temp.path().join("chat_visibility.db"),
                    ..Default::default()
                })
                .unwrap(),
            )
        }

        async fn alice_session(store: &Arc<dyn SessionStore>) -> SessionKey {
            // Unique per call: see `alice_session_hands_every_caller_a_distinct_key`.
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let key = SessionKey::from_key_string(&format!("agent:alicechatvis{n}:main")).unwrap();
            with_scope(
                Some(ScopeAttribution::personal("u-alice")),
                store.get_or_create(&key),
            )
            .await
            .unwrap();
            key
        }

        fn request(method: &str, params: serde_json::Value) -> JsonRpcRequest {
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                method: method.into(),
                params: Some(params),
                id: Some(json!(1)),
            }
        }

        #[tokio::test]
        async fn panel_recovery_scope_checks_current_verified_caller_and_session() {
            use crate::gateway::caller_identity::with_verified_caller_identity;
            let temp = tempfile::tempdir().unwrap();
            let sessions = store(&temp);
            let key = alice_session(&sessions).await;
            let canonical = key.to_key_string();
            assert!(CALLER_USER
                .scope(
                    Some("u-alice".into()),
                    queue_scope(&canonical, sessions.as_ref())
                )
                .await
                .is_none());
            for (user, admitted) in [("u-alice", true), ("u-bob", false)] {
                let scope = with_verified_caller_identity(
                    Some("member".into()),
                    Some(user.into()),
                    false,
                    None,
                    Some(user.into()),
                    queue_scope(&canonical, sessions.as_ref()),
                )
                .await;
                assert_eq!(scope.is_some(), admitted);
            }
            sessions.delete_session(&key).await.unwrap();
            assert!(with_verified_caller_identity(
                Some("member".into()),
                Some("u-alice".into()),
                false,
                None,
                Some("u-alice".into()),
                queue_scope(&canonical, sessions.as_ref()),
            )
            .await
            .is_none());
            let invalid = handle_queue_withdraw(request("chat.queue.withdraw", json!({
                "session_key": canonical, "run_id": "run", "action": "edit", "idempotency_key": " "
            })), sessions.clone(), None).await;
            assert_eq!(invalid.error.unwrap().code, INVALID_PARAMS);
        }

        /// Every test in this module gets its OWN session key. The stores are
        /// per-test tempdirs, but `busy_queue` and `scratchpad_registry` are
        /// process-global and keyed by the canonical session key — a shared
        /// literal made three of these tests read each other's plan bindings
        /// (FL §5.22 round-9 ⓪; red once in four full runs, green alone).
        #[tokio::test]
        async fn alice_session_hands_every_caller_a_distinct_key() {
            let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let first = alice_session(&store(&a)).await;
            let second = alice_session(&store(&b)).await;
            assert_ne!(first.to_key_string(), second.to_key_string());
        }

        /// `chat.abort` with a foreign `session_key`: denied, and the
        /// caller-controlled busy-queue purge that key would otherwise drive
        /// must not fire (bob learns nothing and nothing of alice's is
        /// touched).
        #[tokio::test]
        async fn chat_abort_denies_a_foreign_session_key() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let alice_key = alice_session(&store).await;
            let alice_key_str = alice_key.to_key_string();

            let waiting = crate::gateway::busy_queue::register(&alice_key_str, 8, "queued-1")
                .expect("lane has room");

            let router = Arc::new(crate::gateway::router::AgentRouter::new());
            let event_bus = Arc::new(crate::gateway::event_bus::GatewayEventBus::new());
            let agent_registry = Arc::new(crate::gateway::agent_instance::AgentRegistry::new());
            let execution_adapter: Arc<dyn crate::gateway::ExecutionAdapter> = Arc::new(
                crate::gateway::execution_engine::SimpleExecutionEngine::new(
                    crate::gateway::execution_engine::ExecutionEngineConfig::default(),
                ),
            );
            let run_manager = Arc::new(AgentRunManager::new(
                router,
                event_bus,
                agent_registry,
                execution_adapter,
            ));

            let as_bob = CALLER_USER
                .scope(
                    Some("u-bob".to_string()),
                    handle_abort(
                        request(
                            "chat.abort",
                            json!({ "run_id": "irrelevant", "session_key": alice_key_str }),
                        ),
                        run_manager,
                        store.clone(),
                    ),
                )
                .await;
            assert_eq!(
                as_bob.error.as_ref().map(|e| e.code),
                Some(RESOURCE_NOT_FOUND)
            );
            assert!(
                !waiting.is_cancelled(),
                "a denied abort must not purge the foreign session's queue"
            );
        }

        #[derive(Default)]
        struct AbortRuns {
            active: Option<(&'static str, CancellationToken)>,
            successor: Option<(&'static str, CancellationToken)>,
            resolved_active: bool,
        }

        struct AbortExecutionAdapter {
            session: SessionKey,
            runs: Mutex<AbortRuns>,
            child: CancellationToken,
        }

        impl AbortExecutionAdapter {
            fn at_cancel(&self) -> MutexGuard<'_, AbortRuns> {
                let mut runs = self.runs.lock().unwrap();
                // Model A exiting and B entering just before the adapter selects
                // which token to signal. Both cancellation paths see the handoff.
                if let Some(successor) = runs.successor.take() {
                    assert!(runs.resolved_active, "A must be visible before the handoff");
                    runs.active = Some(successor);
                }
                runs
            }
        }

        #[async_trait::async_trait]
        impl ExecutionAdapter for AbortExecutionAdapter {
            async fn execute(
                &self,
                _request: RunRequest,
                _agent: Arc<AgentInstance>,
                _emitter: Arc<dyn EventEmitter + Send + Sync>,
            ) -> Result<(), ExecutionError> {
                unreachable!("abort does not start a run")
            }

            async fn session_of_run(&self, run_id: &str) -> Option<SessionKey> {
                let mut runs = self.runs.lock().unwrap();
                let found = runs.active.as_ref().is_some_and(|(id, _)| *id == run_id);
                runs.resolved_active |= found;
                found.then(|| self.session.clone())
            }

            async fn cancel(&self, run_id: &str) -> Result<(), ExecutionError> {
                let runs = self.at_cancel();
                match &runs.active {
                    Some((id, token)) if *id == run_id => {
                        token.cancel();
                        Ok(())
                    }
                    _ => Err(ExecutionError::RunNotFound(run_id.to_string())),
                }
            }

            async fn cancel_session(
                &self,
                key: &SessionKey,
            ) -> Result<Option<String>, ExecutionError> {
                assert_eq!(key, &self.session);
                let runs = self.at_cancel();
                self.child.cancel();
                Ok(runs.active.as_ref().map(|(id, token)| {
                    token.cancel();
                    id.to_string()
                }))
            }

            async fn get_status(&self, _run_id: &str) -> Option<RunStatus> {
                None
            }

            async fn active_run_count(&self) -> usize {
                usize::from(self.runs.lock().unwrap().active.is_some())
            }
        }

        fn abort_manager(adapter: Arc<dyn ExecutionAdapter>) -> Arc<AgentRunManager> {
            Arc::new(AgentRunManager::new(
                Arc::new(AgentRouter::new()),
                Arc::new(GatewayEventBus::new()),
                Arc::new(AgentRegistry::new()),
                adapter,
            ))
        }

        #[tokio::test]
        async fn chat_abort_run_only_does_not_resolve_or_signal_an_unmanaged_run() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let session = alice_session(&store).await;
            let key = session.to_key_string();
            let waiting =
                crate::gateway::busy_queue::register(&key, 8, &format!("{key}:waiting")).unwrap();
            let a = CancellationToken::new();
            let b = CancellationToken::new();
            let adapter = Arc::new(AbortExecutionAdapter {
                session,
                runs: Mutex::new(AbortRuns {
                    active: Some(("abort-handoff-a", a.clone())),
                    successor: Some(("abort-handoff-b", b.clone())),
                    ..Default::default()
                }),
                child: CancellationToken::new(),
            });

            let reply = CALLER_USER
                .scope(
                    Some("u-alice".to_string()),
                    handle_abort(
                        request(
                            "chat.abort",
                            json!({"run_id": "abort-handoff-a", "run_only": true}),
                        ),
                        abort_manager(adapter.clone()),
                        store,
                    ),
                )
                .await;
            let runs = adapter.runs.lock().unwrap();
            assert!(
                !runs.resolved_active,
                "exact mode must not look up engine ownership"
            );
            assert_eq!(
                runs.active.as_ref().map(|(id, _)| *id),
                Some("abort-handoff-a")
            );
            assert!(
                runs.successor.is_some(),
                "exact mode must not reach either cancel path"
            );
            assert!(
                !b.is_cancelled(),
                "the successor must not receive a cancel signal"
            );
            assert!(!a.is_cancelled() && !adapter.child.is_cancelled());
            assert!(!waiting.is_cancelled());
            assert_eq!(reply.error.unwrap().code, RESOURCE_NOT_FOUND);
        }

        #[tokio::test]
        async fn chat_abort_legacy_stops_the_session_tree_and_only_purges_with_session_key() {
            use crate::gateway::{btw, busy_queue};

            for (mode, purge) in [(None, false), (None, true), (Some(false), true)] {
                let temp = tempfile::tempdir().unwrap();
                let store = store(&temp);
                let session = alice_session(&store).await;
                let main = session.to_key_string();
                let side = btw::side_session_of(&session).unwrap().to_key_string();
                let main_waiter =
                    busy_queue::register(&main, 8, &format!("{main}:waiting")).unwrap();
                let side_waiter =
                    busy_queue::register(&side, 8, &format!("{side}:waiting")).unwrap();
                let active = CancellationToken::new();
                let adapter = Arc::new(AbortExecutionAdapter {
                    session,
                    runs: Mutex::new(AbortRuns {
                        active: Some(("abort-active", active.clone())),
                        ..Default::default()
                    }),
                    child: CancellationToken::new(),
                });
                let mut params = json!({"run_id": "abort-active"});
                if let Some(run_only) = mode {
                    params["run_only"] = json!(run_only);
                }
                if purge {
                    params["session_key"] = json!(main);
                }

                let reply = CALLER_USER
                    .scope(
                        Some("u-alice".to_string()),
                        handle_abort(
                            request("chat.abort", params),
                            abort_manager(adapter.clone()),
                            store,
                        ),
                    )
                    .await;
                assert!(active.is_cancelled());
                assert!(adapter.child.is_cancelled());
                assert_eq!(main_waiter.is_cancelled(), purge);
                assert_eq!(side_waiter.is_cancelled(), purge);
                assert_eq!(
                    reply.result.unwrap(),
                    json!({"run_id": "abort-active", "aborted": true, "dropped": if purge { 2 } else { 0 }})
                );
            }
        }

        #[tokio::test]
        async fn chat_abort_run_only_rejects_unmanaged_queue_tickets_without_purging() {
            use crate::gateway::busy_queue;

            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let session = alice_session(&store).await;
            let main = session.to_key_string();
            let run_id = format!("{main}:requested");
            let requested = busy_queue::register(&main, 8, &run_id).unwrap();
            let other = busy_queue::register(&main, 8, &format!("{main}:other")).unwrap();
            let manager = abort_manager(Arc::new(AbortExecutionAdapter {
                session,
                runs: Mutex::new(AbortRuns::default()),
                child: CancellationToken::new(),
            }));

            for (caller, session_key, expected_code) in [
                ("u-bob", None, RESOURCE_NOT_FOUND),
                ("u-alice", Some(json!(main)), INVALID_PARAMS),
                ("u-alice", Some(serde_json::Value::Null), INVALID_PARAMS),
            ] {
                let mut params = json!({"run_id": run_id, "run_only": true});
                if let Some(key) = session_key {
                    params["session_key"] = key;
                }
                let reply = CALLER_USER
                    .scope(
                        Some(caller.to_string()),
                        handle_abort(
                            request("chat.abort", params),
                            manager.clone(),
                            store.clone(),
                        ),
                    )
                    .await;
                assert_eq!(reply.error.unwrap().code, expected_code);
                assert!(!requested.is_cancelled() && !other.is_cancelled());
            }

            let reply = CALLER_USER
                .scope(
                    Some("u-alice".to_string()),
                    handle_abort(
                        request("chat.abort", json!({"run_id": run_id, "run_only": true})),
                        manager,
                        store,
                    ),
                )
                .await;
            assert!(!requested.is_cancelled() && !other.is_cancelled());
            assert_eq!(reply.error.unwrap().code, RESOURCE_NOT_FOUND);
        }

        struct PausedSimpleAdapter {
            engine: crate::gateway::execution_engine::SimpleExecutionEngine,
            submitted: tokio::sync::Notify,
            resume: tokio::sync::Notify,
            finished: tokio::sync::Notify,
        }

        #[async_trait::async_trait]
        impl ExecutionAdapter for PausedSimpleAdapter {
            async fn execute(
                &self,
                _request: RunRequest,
                _agent: Arc<AgentInstance>,
                _emitter: Arc<dyn EventEmitter + Send + Sync>,
            ) -> Result<(), ExecutionError> {
                panic!("chat.send must use the managed path for an authenticated caller")
            }

            fn chat_run_cancellation(
                &self,
            ) -> Option<crate::gateway::execution_adapter::ChatRunCancellation> {
                self.engine.chat_run_cancellation()
            }

            async fn execute_chat_run(
                &self,
                request: RunRequest,
                agent: Arc<AgentInstance>,
                emitter: Arc<dyn EventEmitter + Send + Sync>,
                cancellation: crate::gateway::execution_adapter::ChatRunCancellation,
            ) -> Result<(), ExecutionError> {
                self.submitted.notify_one();
                self.resume.notified().await;
                let result = self
                    .engine
                    .execute_chat_run(request, agent, emitter, cancellation)
                    .await;
                assert!(matches!(result, Err(ExecutionError::Cancelled)));
                self.finished.notify_one();
                result
            }

            async fn cancel(&self, _run_id: &str) -> Result<(), ExecutionError> {
                panic!("exact stop must not call adapter.cancel")
            }

            async fn get_status(&self, run_id: &str) -> Option<RunStatus> {
                self.engine.get_status(run_id).await
            }

            async fn active_run_count(&self) -> usize {
                self.engine.active_run_count().await
            }
        }

        #[tokio::test]
        async fn chat_abort_run_only_cancels_the_bound_receipt_before_fallback_admission() {
            use crate::gateway::event_visibility::EventVisibilityIndex;
            use crate::gateway::execution_engine::{ExecutionEngineConfig, SimpleExecutionEngine};
            use crate::gateway::AgentInstanceConfig;

            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let adapter = Arc::new(PausedSimpleAdapter {
                engine: SimpleExecutionEngine::new(ExecutionEngineConfig::default()),
                submitted: Default::default(),
                resume: Default::default(),
                finished: Default::default(),
            });
            let registry = Arc::new(AgentRegistry::new());
            let agent = AgentInstance::new(
                AgentInstanceConfig {
                    agent_id: "main".into(),
                    workspace: temp.path().join("workspace"),
                    agent_dir: temp.path().join("agent"),
                    ..AgentInstanceConfig::default()
                },
                store.clone(),
            )
            .unwrap();
            registry.register(agent).await;
            let bus = Arc::new(GatewayEventBus::new());
            let mut frames = bus.subscribe();
            let manager = Arc::new(
                AgentRunManager::new(Arc::new(AgentRouter::new()), bus, registry, adapter.clone())
                    .with_session_store(store.clone()),
            );
            let receipt = CALLER_USER
                .scope(
                    Some("u-alice".into()),
                    handle_send(
                        request(
                            "chat.send",
                            json!({"input": "must not reach fallback", "session_key": "agent:main:exact-fallback-admission", "stream": false, "run_only": true}),
                        ),
                        manager.clone(),
                    ),
                )
                .await
                .result
                .expect("chat.send receipt");
            let run_id = receipt["run_id"].as_str().unwrap();
            let session_key =
                SessionKey::from_key_string(receipt["session_key"].as_str().unwrap()).unwrap();
            let wait = std::time::Duration::from_secs(3);
            tokio::time::timeout(wait, adapter.submitted.notified())
                .await
                .unwrap();
            assert_eq!(
                store
                    .get_metadata(&session_key)
                    .await
                    .unwrap()
                    .unwrap()
                    .owner_user_id
                    .as_deref(),
                Some("u-alice")
            );

            let key = session_key.to_key_string();
            let other =
                crate::gateway::busy_queue::register(&key, 8, &format!("{run_id}:other")).unwrap();
            let abort = || {
                handle_abort(
                    request("chat.abort", json!({"run_id": run_id, "run_only": true})),
                    manager.clone(),
                    store.clone(),
                )
            };
            assert_eq!(abort().await.error.unwrap().code, RESOURCE_NOT_FOUND);
            assert_eq!(
                CALLER_USER
                    .scope(Some("u-bob".into()), abort())
                    .await
                    .error
                    .unwrap()
                    .code,
                RESOURCE_NOT_FOUND
            );
            assert_eq!(
                CALLER_USER
                    .scope(Some("u-alice".into()), abort())
                    .await
                    .result
                    .unwrap(),
                json!({"run_id": run_id, "aborted": true, "dropped": 0})
            );
            adapter.resume.notify_one();
            tokio::time::timeout(wait, adapter.finished.notified())
                .await
                .unwrap();
            let index = EventVisibilityIndex::new();
            let mut owner_terminals = Vec::new();
            let mut outsider_terminals = Vec::new();
            loop {
                let frame = match frames.try_recv() {
                    Ok(frame) => serde_json::from_str::<serde_json::Value>(&frame).unwrap(),
                    Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
                    Err(error) => panic!("simulated gateway lost a frame: {error}"),
                };
                let topic = frame["method"].as_str().unwrap();
                let payload = frame.get("params");
                index.note_frame(topic, payload).await;
                if frame["params"]["run_id"] != run_id {
                    continue;
                }
                assert_ne!(topic, "stream.run_accepted", "the stop predates admission");
                if matches!(topic, "stream.run_error" | "stream.run_complete") {
                    for (caller, received) in [
                        ("u-alice", &mut owner_terminals),
                        ("u-bob", &mut outsider_terminals),
                    ] {
                        if index
                            .event_admits_for(
                                topic,
                                payload,
                                Some(caller),
                                Some("member"),
                                &store,
                                None,
                            )
                            .await
                        {
                            received.push(frame.clone());
                        }
                    }
                }
            }
            assert_eq!(
                owner_terminals.len(),
                1,
                "the owner receives exactly one terminal before RunAccepted"
            );
            assert!(outsider_terminals.is_empty());
            assert_eq!(owner_terminals[0]["method"], "stream.run_error");
            assert_eq!(owner_terminals[0]["params"]["error_code"], "CANCELLED");
            assert_eq!(owner_terminals[0]["params"]["session_key"], key.as_str());
            assert!(adapter.engine.get_status(run_id).await.is_none());
            assert!(!other.is_cancelled());
            assert_eq!(
                CALLER_USER
                    .scope(Some("u-alice".into()), abort())
                    .await
                    .result
                    .unwrap(),
                json!({"run_id": run_id, "aborted": false, "dropped": 0})
            );
        }

        #[tokio::test]
        async fn fallback_chat_send_accepts_legacy_positional_params_without_exact_opt_in() {
            use crate::gateway::execution_engine::{ExecutionEngineConfig, SimpleExecutionEngine};
            use crate::gateway::AgentInstanceConfig;

            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let registry = Arc::new(AgentRegistry::new());
            let agent = AgentInstance::new(
                AgentInstanceConfig {
                    agent_id: "main".into(),
                    workspace: temp.path().join("workspace"),
                    agent_dir: temp.path().join("agent"),
                    ..AgentInstanceConfig::default()
                },
                store.clone(),
            )
            .unwrap();
            registry.register(agent).await;
            let manager = Arc::new(
                AgentRunManager::new(
                    Arc::new(AgentRouter::new()),
                    Arc::new(GatewayEventBus::new()),
                    registry,
                    Arc::new(SimpleExecutionEngine::new(ExecutionEngineConfig::default())),
                )
                .with_session_store(store.clone()),
            );
            for catalog in [json!(null), json!({"key":{}, "review":{}})] {
                let response = handle_send(
                    request(
                        "chat.send",
                        json!({"message":"unverified", "catalog_submission":catalog}),
                    ),
                    manager.clone(),
                )
                .await;
                assert!(
                    response.error.is_some(),
                    "catalog context must never fall back to plain chat"
                );
            }
            for (mode, message) in [("queue", "draft"), ("force_insert", "")] {
                let response = handle_send(
                    request("chat.send", json!({"message": message, "queue_mode": mode})),
                    manager.clone(),
                )
                .await;
                assert!(response.result.is_none());
                assert!(response
                    .error
                    .unwrap()
                    .message
                    .contains("require the real execution engine"));
            }
            CALLER_USER
                .scope(Some("u-alice".into()), async {
                    let receipt = handle_send(request("chat.send", json!(["hi"])), manager.clone())
                        .await
                        .result
                        .expect("legacy positional chat.send returns a receipt");
                    assert_eq!(receipt["streaming"], true);
                    let run_id = receipt["run_id"].as_str().unwrap();
                    let abort = handle_abort(
                        request("chat.abort", json!({"run_id": run_id, "run_only": true})),
                        manager.clone(),
                        store.clone(),
                    )
                    .await;
                    assert_eq!(abort.error.unwrap().code, RESOURCE_NOT_FOUND);
                })
                .await;
        }

        /// End-to-end coverage for `chat.history`'s `"pending"` key: drives
        /// the real `handle_history`, not just `busy_queue::pending_for` in
        /// isolation, so a future edit swapping `&canonical` for
        /// `params.session_key` (or dropping the field) would fail here even
        /// though `pending_for` itself stayed correct.
        ///
        /// Addresses the session by a differently-cased-but-equivalent
        /// spelling, on purpose: `normalize_agent_id` folds it to the same
        /// `SessionKey`, so the session lookup still succeeds either way, but
        /// only the CANONICAL string is what `busy_queue::register` (and
        /// production's `register_run`) key the lane on — a raw,
        /// non-canonical `params.session_key` would look up a lane that was
        /// never registered under that exact spelling and silently report no
        /// one waiting, which is the bug this test exists to catch (see the
        /// call site's own comment).
        ///
        /// Uses its own, differently-cased key rather than `alice_session`:
        /// the casing is the point of this test (see above). `alice_session`
        /// hands out a unique key per call, so no lane is shared either way.
        #[tokio::test]
        async fn chat_history_reports_the_sessions_pending_lane() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let key = SessionKey::main("HistoryPendingTest");
            store.get_or_create(&key).await.unwrap();
            let canonical = key.to_key_string();
            assert_eq!(
                canonical, "agent:historypendingtest:main",
                "test premise: agent_id normalizes to lowercase"
            );

            let _waiting = crate::gateway::busy_queue::register(&canonical, 8, "queued-1")
                .expect("lane has room");

            let response = handle_history(
                request(
                    "chat.history",
                    json!({ "session_key": "agent:HistoryPendingTest:main" }),
                ),
                store.clone(),
                None,
            )
            .await;

            let pending = response
                .result
                .as_ref()
                .and_then(|r| r.get("pending"))
                .unwrap_or_else(|| {
                    panic!("chat.history response carried no \"pending\" key: {response:?}")
                });
            assert_eq!(
                pending,
                &json!([{ "run_id": "queued-1", "ahead": 0 }]),
                "the session's own waiting lane must be reported verbatim, even \
                 when addressed by a non-canonical spelling of the same session"
            );
        }

        /// Pins the invariant `handle_abort`'s comment relies on for its
        /// malformed-`session_key` fallthrough: a malformed key can only
        /// ever collide with a real `busy_queue` entry if SOME canonical
        /// `to_key_string()` output could also fail to parse back — round
        /// trip it for a representative sample of every `SessionKey`
        /// variant shape and confirm none do. This is the guard that
        /// upgrades the assumption from "a comment" to "load-bearing and
        /// checked".
        #[test]
        fn a_canonical_session_key_always_round_trips_so_a_malformed_one_cannot_collide() {
            for key in [
                SessionKey::main("roundtrip-main"),
                SessionKey::peer("roundtrip-peer", "window-1"),
                SessionKey::task("roundtrip-task", "cron", "job-1"),
            ] {
                let canonical = key.to_key_string();
                assert!(
                    SessionKey::from_key_string(&canonical).is_some(),
                    "every canonical session key string must parse back — \
                     `{canonical}` did not, which would let a malformed \
                     caller-supplied key collide with a real busy_queue entry"
                );
            }
            // And the converse half of the same invariant: a string that
            // fails to parse is exactly the shape `handle_abort` lets fall
            // through unguarded — confirm a garbage string really does fail,
            // so that fallthrough branch is provably reachable and provably
            // safe, not just assumed.
            assert!(SessionKey::from_key_string("not a real session key").is_none());
        }

        #[tokio::test]
        async fn chat_history_tools_repeat_safe_snapshots_across_authorized_pages_without_trace() {
            use crate::gateway::handlers::session::{handle_history_db, handle_preview_db};
            use crate::gateway::session_store::types::MessageRecord;
            use crate::session::events::{RunOutcome, ToolOutputMetadata};
            use crate::session::projection::row_id;
            use crate::session::store::{install_test_event_store, SessionEventStore};

            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let key = alice_session(&store).await;
            let canonical = key.to_key_string();
            let events = install_test_event_store();
            let turn_id = uuid::Uuid::new_v4();
            let private_input = "private-input-only-in-event-log";
            let start = |run_id: &str| SessionEvent::RunStarted {
                workspace_evidence: None,
                run_id: run_id.into(),
                at: 1,
                project_root: None,
                envelope: None,
                telecom_provenance: Default::default(),
            };
            let event_rows = [
                start("original-run"),
                SessionEvent::ToolCallRequested {
                    identity: None,
                    turn_id,
                    call_id: "call-1".into(),
                    name: "file_edit".into(),
                    input: json!({ "path": private_input }),
                    at: 2,
                },
                SessionEvent::RunFinished {
                    run_id: "original-run".into(),
                    outcome: RunOutcome::Errored,
                    at: 3,
                },
                start("repair-run"),
                SessionEvent::ToolResult {
                    turn_id,
                    call_id: "call-1".into(),
                    output: ToolOutput {
                        value: json!({ "output": "delivery" }),
                        metadata: ToolOutputMetadata {
                            latency_ms: 7,
                            ..Default::default()
                        },
                    },
                    at: 5,
                },
            ];
            for (index, event) in event_rows.iter().enumerate() {
                let seq = index as u64 + 1;
                events.append(&key, seq, event, seq as i64).await.unwrap();
            }
            for (seq, content, tool_name) in [
                (2, private_input, Some("file_edit".into())),
                (5, "delivery", None),
            ] {
                store
                    .append_message(
                        &key,
                        MessageRecord {
                            id: row_id(&canonical, seq),
                            role: "tool".into(),
                            content: content.into(),
                            timestamp: 1_700_000_000 + seq as i64,
                            metadata: None,
                            input_tokens: 0,
                            output_tokens: 0,
                            tool_call_id: Some("call-1".into()),
                            tool_name,
                        },
                    )
                    .await
                    .unwrap();
                if seq == 2 {
                    let preview = CALLER_USER
                        .scope(
                            Some("u-alice".into()),
                            handle_preview_db(
                                request(
                                    "sessions.preview",
                                    json!({"session_key": canonical, "limit": 0}),
                                ),
                                store.clone(),
                            ),
                        )
                        .await
                        .result
                        .unwrap();
                    assert_eq!(preview["messages"], json!([]));
                    assert_eq!(preview["meta"]["last_message_preview"], "");
                    assert!(!preview.to_string().contains(private_input));
                }
            }
            let read = |scrollback| {
                history_response(
                    &store,
                    json!({
                        "session_key": canonical,
                        "limit": 1,
                        "scrollback": scrollback,
                    }),
                )
            };
            let tail = CALLER_USER
                .scope(Some("u-alice".into()), read(json!({})))
                .await
                .result
                .unwrap();
            let cursor = tail["scrollback"]["next_before"].as_str().unwrap();
            let earlier = CALLER_USER
                .scope(Some("u-alice".into()), read(json!({"before": cursor})))
                .await
                .result
                .unwrap();
            let expected = json!({
                "run_id": "original-run", "call_id": "call-1", "name": "file_edit",
                "status": "unknown", "observed_through": 5, "duration_ms": 7,
                "delivery_missing": false,
            });
            assert_eq!(tail["messages"][0]["tool_call"], expected);
            assert_eq!(earlier["messages"][0]["tool_call"], expected);
            assert_ne!(
                tail["messages"][0]["message_id"],
                earlier["messages"][0]["message_id"]
            );
            assert_eq!(earlier["messages"][0]["content"], "");
            assert!(!tail.to_string().contains(private_input));
            assert!(!earlier.to_string().contains(private_input));

            let (legacy, preview) = CALLER_USER
                .scope(Some("u-alice".into()), async {
                    let params = json!({"session_key": canonical, "limit": 2});
                    let history = handle_history_db(
                        request("sessions.history", params.clone()),
                        store.clone(),
                    )
                    .await;
                    let preview =
                        handle_preview_db(request("sessions.preview", params), store.clone()).await;
                    (history.result.unwrap(), preview.result.unwrap())
                })
                .await;
            for response in [legacy, preview] {
                assert_eq!(response["messages"][0]["content"], "");
                assert_eq!(response["messages"][1]["content"], "delivery");
                assert!(!response.to_string().contains(private_input));
            }

            let denied = CALLER_USER
                .scope(Some("u-bob".into()), read(json!({"before": cursor})))
                .await;
            assert_eq!(
                denied.error.as_ref().map(|err| err.code),
                Some(RESOURCE_NOT_FOUND)
            );
            assert!(denied.result.is_none());
        }

        #[tokio::test]
        async fn chat_history_denies_cross_user_as_not_found() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let alice_key = alice_session(&store).await;
            let alice_key_str = alice_key.to_key_string();

            let as_bob = CALLER_USER
                .scope(
                    Some("u-bob".to_string()),
                    handle_history(
                        request(
                            "chat.history",
                            json!({ "session_key": alice_key_str, "context_progress": true }),
                        ),
                        store.clone(),
                        None,
                    ),
                )
                .await;
            assert_eq!(
                as_bob.error.as_ref().map(|e| e.code),
                Some(RESOURCE_NOT_FOUND)
            );
            assert!(
                as_bob.result.is_none(),
                "a denied history must not leak the live-turn pointer either — \
                 `active_run` is resolved after this gate, and a refusal that \
                 carried a result would be answering a question it just refused"
            );
        }

        #[tokio::test]
        async fn claimed_room_history_requires_membership_key_and_matching_scope() {
            let _guard = crate::projects::roster::TEST_GUARD
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let projects = crate::projects::ProjectStore::shared();
            let room = projects
                .create("empty history room", Some("u-room-member"), None)
                .unwrap();
            let key = SessionKey::project_room("main", &room.id);
            let temp = tempfile::tempdir().unwrap();
            let sessions = store(&temp);
            let params = |key: &SessionKey| {
                json!({
                    "session_key": key.to_key_string(),
                    "room_project_id": room.id,
                    "scrollback": {},
                })
            };
            let read = |user: &str, params| {
                CALLER_USER.scope(Some(user.to_owned()), history_response(&sessions, params))
            };
            let unclaimed = read("u-room-member", params(&key)).await;
            assert_eq!(unclaimed.error.unwrap().code, RESOURCE_NOT_FOUND);

            projects
                .claim_session_key(&room.id, &key.to_key_string())
                .unwrap();
            let empty = read("u-room-member", params(&key)).await.result.unwrap();
            assert_eq!(empty["session_key"], key.to_key_string());
            assert_eq!(empty["messages"], json!([]));
            assert_eq!(empty["scrollback"]["status"], "ready");
            let mut invalid = params(&key);
            invalid["scrollback"]["before"] = json!("malformed");
            assert_eq!(
                read("u-room-member", invalid).await.error.unwrap().code,
                INVALID_PARAMS
            );

            for (user, requested) in [
                ("u-room-outsider", key.clone()),
                ("u-room-member", SessionKey::main("unrelated")),
            ] {
                let denied = read(user, params(&requested)).await;
                assert!(denied.result.is_none());
                assert_eq!(denied.error.unwrap().code, RESOURCE_NOT_FOUND);
            }

            with_scope(
                Some(ScopeAttribution::personal("u-room-member")),
                sessions.get_or_create(&key),
            )
            .await
            .unwrap();
            let mismatched = read("u-room-member", params(&key)).await;
            assert!(mismatched.result.is_none());
            assert_eq!(mismatched.error.unwrap().code, RESOURCE_NOT_FOUND);
        }

        #[tokio::test]
        async fn chat_history_scrollback_admits_session_before_checking_the_token() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let alice = alice_session(&store).await;
            let missing = SessionKey::main("scrollback-missing");
            for cursor in [json!("bad="), json!(42)] {
                let params = |key: &SessionKey| json!({"session_key": key.to_key_string(), "scrollback": {"before": cursor}});
                let mut refused = Vec::new();
                for key in [&alice, &missing] {
                    let response = CALLER_USER
                        .scope(Some("u-bob".into()), history_response(&store, params(key)))
                        .await;
                    assert!(response.result.is_none());
                    let error = response.error.unwrap();
                    assert_eq!(error.code, RESOURCE_NOT_FOUND);
                    refused.push(serde_json::to_value(error).unwrap());
                }
                assert_eq!(refused[0], refused[1]);
                let visible = CALLER_USER
                    .scope(
                        Some("u-alice".into()),
                        history_response(&store, params(&alice)),
                    )
                    .await;
                assert_eq!(visible.error.unwrap().code, INVALID_PARAMS);
            }
        }

        /// The settings snapshot is part of this response's contract for the
        /// same reason `active_run` and `plan` are: they are one snapshot with
        /// the transcript, and a client that had to fetch them separately would
        /// spend a window rendering a conversation while describing a different
        /// one's mode, tier and token count.
        ///
        /// This is the wire that makes reopening a terminal mid-task land you
        /// back where you were. Before it, no keyed surface reported a session's
        /// own settings at all: `sessions.list` carried three of them (and not
        /// `think_level`), and nothing carried them for a client attaching by
        /// key — so a reopened client painted the install defaults over a
        /// conversation the run loop was still governing by its stored values.
        #[tokio::test]
        async fn history_carries_the_sessions_own_settings() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let alice_key = alice_session(&store).await;

            // Arm every knob the way a real conversation would have.
            let patch = crate::gateway::session_store::types::SessionPatch {
                metadata: Some(json!({
                    "exec_tier": "ask",
                    "session_mode": "code",
                    "think_level": "high",
                    "memory_mode": "off",
                })),
                ..Default::default()
            };
            store.patch_session(&alice_key, &patch).await.unwrap();

            let resp = CALLER_USER
                .scope(
                    Some("u-alice".to_string()),
                    handle_history(
                        request(
                            "chat.history",
                            json!({ "session_key": alice_key.to_key_string() }),
                        ),
                        store.clone(),
                        None,
                    ),
                )
                .await;
            let result = resp.result.expect("alice may read her own history");
            let session = result.get("session").expect(
                "the settings snapshot must always be emitted — absent reads to a client \
                         as an old core, and it then shows the install defaults",
            );

            // Parsed through the shared contract type, not poked at with string
            // keys: this is the type the TUI deserializes, so a field renamed on
            // one side has to fail here rather than in a terminal.
            let snapshot: aleph_protocol::SessionSnapshot =
                serde_json::from_value(session.clone()).expect("snapshot parses as the contract");

            assert_eq!(snapshot.session_key, alice_key.to_key_string());
            assert_eq!(snapshot.exec_tier.as_deref(), Some("ask"));
            assert_eq!(snapshot.mode.as_deref(), Some("code"));
            assert_eq!(
                snapshot.think_level.as_deref(),
                Some("high"),
                "the twin that reached no client surface until now"
            );
            assert_eq!(snapshot.memory_mode.as_deref(), Some("off"));
        }

        #[tokio::test]
        async fn history_reads_the_live_mode_default_without_creating_an_override() {
            use crate::config::types::policies::{ModeChoice, SessionMode};
            use crate::gateway::execution_engine::{ExecutionEngineConfig, SimpleExecutionEngine};
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let key = alice_session(&store).await.to_key_string();
            let config = Arc::new(tokio::sync::RwLock::new(crate::Config::default()));
            let manager = Arc::new(
                AgentRunManager::new(
                    Arc::new(AgentRouter::new()),
                    Arc::new(GatewayEventBus::new()),
                    Arc::new(AgentRegistry::new()),
                    Arc::new(SimpleExecutionEngine::new(ExecutionEngineConfig::default())),
                )
                .with_app_config(config.clone()),
            );
            for choice in [ModeChoice::Fixed(SessionMode::Work), ModeChoice::Auto] {
                config.write().await.policies.mode = choice;
                let response = CALLER_USER
                    .scope(
                        Some("u-alice".to_string()),
                        handle_history(
                            request("chat.history", json!({ "session_key": key, "limit": 1 })),
                            store.clone(),
                            Some(manager.clone()),
                        ),
                    )
                    .await;
                let session = &response.result.unwrap()["session"];
                assert_eq!(session["default_mode"], choice.id());
                assert!(session.get("mode").is_none());
            }
        }

        /// An unset knob is reported as absent, never as a value. The client
        /// renders absent as "follows the global default"; a concrete value
        /// here would be the server inventing one, and the two are
        /// indistinguishable downstream.
        #[tokio::test]
        async fn an_unconfigured_session_reports_no_overrides() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let alice_key = alice_session(&store).await;

            let resp = CALLER_USER
                .scope(
                    Some("u-alice".to_string()),
                    handle_history(
                        request(
                            "chat.history",
                            json!({ "session_key": alice_key.to_key_string() }),
                        ),
                        store.clone(),
                        None,
                    ),
                )
                .await;
            let result = resp.result.expect("alice may read her own history");
            let snapshot: aleph_protocol::SessionSnapshot =
                serde_json::from_value(result["session"].clone()).expect("snapshot parses");
            assert_eq!(snapshot.exec_tier, None);
            assert_eq!(snapshot.mode, None);
            assert_eq!(snapshot.think_level, None);
            assert_eq!(snapshot.memory_mode, None);
            assert_eq!(snapshot.model_pin, None);
        }

        /// The live-turn pointer is part of this response's contract: the Panel
        /// reads `active_run` to decide whether a session it has just opened is
        /// mid-turn and should be joined. Present-and-null is the answer for
        /// "nothing running" AND for a build with no run manager wired; both
        /// mean "no live turn to join". A missing key would be indistinguishable
        /// from an old core to the client's parser, so pin that it is emitted.
        #[tokio::test]
        async fn history_always_carries_the_live_turn_pointer() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let alice_key = alice_session(&store).await;

            let resp = CALLER_USER
                .scope(
                    Some("u-alice".to_string()),
                    handle_history(
                        request(
                            "chat.history",
                            json!({ "session_key": alice_key.to_key_string() }),
                        ),
                        store.clone(),
                        None,
                    ),
                )
                .await;
            let result = resp.result.expect("alice may read her own history");
            assert!(
                result.get("active_run").is_some(),
                "`active_run` must always be emitted — absent reads to the \
                 client as an old core, not as `nothing is running`"
            );
            assert!(
                result["active_run"].is_null(),
                "no run manager ⇒ no live turn this handler can confirm"
            );
            assert!(
                result.get("active_run_elapsed_ms").is_some(),
                "the age rides beside `active_run` and is emitted on the same \
                 terms: absent would read to a client as an old core rather \
                 than as `I could not measure it`"
            );
            assert!(
                result["active_run_elapsed_ms"].is_null(),
                "no run to measure ⇒ no age; a client reads null as `count from \
                 now`, never as `it started now`"
            );
            assert!(
                result["active_run"].is_string() || result["active_run"].is_null(),
                "`active_run` stays `string | null` on the wire — the TUI's \
                 three-way parse keys off its PRESENCE and the Panel off its \
                 value, so widening it into an object to carry the age would \
                 have broken both"
            );
            assert!(
                result.get("plan").is_some(),
                "`plan` must always be emitted for the same reason: absent reads \
                 to the client's parser as an old core, and it treats that as \
                 `say nothing about the plan` rather than `there is no plan`"
            );
            assert!(
                result["plan"].is_null(),
                "this session never bound a scratchpad"
            );
        }

        /// The reason this field exists: a client that just attached learns the
        /// durable checklist from the FILE, not by replaying a lossy trace it
        /// may not even have (mid-run, or a plan older than the fetch window).
        #[tokio::test]
        async fn history_serves_the_durable_execution_list() {
            let _home = crate::utils::paths::IsolatedAlephHome::new();
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let alice_key = alice_session(&store).await;
            let canonical = alice_key.to_key_string();

            // Exactly what the `scratchpad` tool does on a `set_plan`.
            let project = "hist-plan-probe";
            crate::builtin_tools::scratchpad_registry::set_active(&canonical, project);
            crate::memory::scratchpad::ScratchpadManager::new(project, &canonical)
                .set_plan(
                    Some("Ship auth"),
                    &[
                        crate::memory::scratchpad::PlanItem {
                            number: None,
                            text: "Design".into(),
                            status: crate::memory::scratchpad::PlanItemStatus::Done,
                        },
                        crate::memory::scratchpad::PlanItem {
                            number: None,
                            text: "Build".into(),
                            status: crate::memory::scratchpad::PlanItemStatus::InProgress,
                        },
                    ],
                )
                .await
                .unwrap();

            let resp = CALLER_USER
                .scope(
                    Some("u-alice".to_string()),
                    handle_history(
                        request("chat.history", json!({ "session_key": canonical })),
                        store.clone(),
                        None,
                    ),
                )
                .await;
            let result = resp.result.expect("alice may read her own history");
            let change = crate::builtin_tools::scratchpad::version::read_committed(&canonical)
                .await
                .unwrap();
            assert_eq!(result["plan_stamp"], json!(change.plan_stamp));
            assert_eq!(result["plan"], json!(change.plan));
            let plan = &result["plan"];
            assert_eq!(plan["objective"], "Ship auth");
            assert_eq!(plan["items"][0]["status"], "completed");
            assert_eq!(plan["items"][1]["status"], "in_progress");
            assert_eq!(plan["complete"], false);

            crate::builtin_tools::scratchpad_registry::clear(&canonical);
        }

        /// The gate the plan inherits is the transcript's own. A caller who
        /// cannot see the session must not learn its checklist either — and
        /// must not be able to tell "denied" from "no such session".
        #[tokio::test]
        async fn a_denied_history_does_not_leak_the_execution_list() {
            let _home = crate::utils::paths::IsolatedAlephHome::new();
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let alice_key = alice_session(&store).await;
            let canonical = alice_key.to_key_string();

            let project = "hist-plan-leak-probe";
            crate::builtin_tools::scratchpad_registry::set_active(&canonical, project);
            crate::memory::scratchpad::ScratchpadManager::new(project, &canonical)
                .set_plan(
                    Some("Alice's secret objective"),
                    &[crate::memory::scratchpad::PlanItem::pending("secret step")],
                )
                .await
                .unwrap();

            let as_bob = CALLER_USER
                .scope(
                    Some("u-bob".to_string()),
                    handle_history(
                        request("chat.history", json!({ "session_key": canonical })),
                        store.clone(),
                        None,
                    ),
                )
                .await;
            assert_eq!(
                as_bob.error.as_ref().map(|e| e.code),
                Some(RESOURCE_NOT_FOUND)
            );
            assert!(as_bob.result.is_none());
            let rendered = serde_json::to_string(&as_bob).unwrap();
            assert!(
                !rendered.contains("secret"),
                "the refusal leaked plan text: {rendered}"
            );

            crate::builtin_tools::scratchpad_registry::clear(&canonical);
        }

        #[tokio::test]
        async fn chat_clear_denies_cross_user_as_not_found() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let alice_key = alice_session(&store).await;
            let alice_key_str = alice_key.to_key_string();

            let as_bob = CALLER_USER
                .scope(
                    Some("u-bob".to_string()),
                    handle_clear(
                        request("chat.clear", json!({ "session_key": alice_key_str })),
                        store.clone(),
                        None,
                    ),
                )
                .await;
            assert_eq!(
                as_bob.error.as_ref().map(|e| e.code),
                Some(RESOURCE_NOT_FOUND)
            );
        }

        #[tokio::test]
        async fn chat_rewind_denies_cross_user_as_not_found() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let alice_key = alice_session(&store).await;
            let alice_key_str = alice_key.to_key_string();

            let as_bob = CALLER_USER
                .scope(
                    Some("u-bob".to_string()),
                    handle_rewind(
                        request(
                            "chat.rewind",
                            json!({ "session_key": alice_key_str, "seq": 1 }),
                        ),
                        store.clone(),
                        None,
                    ),
                )
                .await;
            assert_eq!(
                as_bob.error.as_ref().map(|e| e.code),
                Some(RESOURCE_NOT_FOUND)
            );
        }

        // ── chat.context_estimate ────────────────────────────────────────

        /// A harness whose ONLY job is to prove whether the estimator ran.
        /// The default `estimate_context` returns `None`, which would make a
        /// denial and a pass-through indistinguishable — so this one returns
        /// a value no other code path can produce.
        struct CountingEstimator(std::sync::Arc<std::sync::atomic::AtomicUsize>);

        const SENTINEL_WINDOW: u32 = 424_242;

        #[async_trait::async_trait]
        impl crate::orchestrator::dispatch::HarnessRunner for CountingEstimator {
            #[allow(clippy::too_many_arguments)]
            async fn run(
                &self,
                _s: String,
                _sp: Arc<crate::orchestrator::flow_spec::FlowSpec>,
                _i: crate::orchestrator::flow_spec::FlowInput,
                _sb: Arc<dyn crate::sandbox::Sandbox>,
                _ev: tokio::sync::broadcast::Sender<crate::orchestrator::dispatch::FlowStreamEvent>,
                _c: tokio_util::sync::CancellationToken,
                _tool_service_override: Option<Arc<dyn crate::tools::service::ToolService>>,
                _trace_sink: Option<Arc<dyn crate::harness::TraceSink>>,
                _interaction_manifest: Option<crate::thinker::InteractionManifest>,
                _workspace_override: Option<std::path::PathBuf>,
                _max_iterations_override: Option<u32>,
                _transient_context: Option<String>,
                _think_level: Option<crate::agents::thinking::ThinkLevel>,
                _envelope: crate::thinker::TurnEnvelope,
                _turn_model: Option<crate::orchestrator::dispatch::RunModelDirective>,
                _run_id: String,
                _telecom_public: Option<crate::gateway::telecom::TelecomPublicContext>,
            ) -> Result<
                crate::orchestrator::dispatch::FlowOutcome,
                crate::orchestrator::errors::FlowError,
            > {
                unimplemented!("context_estimate tests never dispatch a run")
            }

            async fn estimate_context(
                &self,
                _session: &SessionKey,
                _spec: &crate::orchestrator::flow_spec::FlowSpec,
            ) -> Option<crate::orchestrator::harness_bridge::context_estimate::ContextEstimate>
            {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Some(
                    crate::orchestrator::harness_bridge::context_estimate::ContextEstimate {
                        used_tokens: 1_234,
                        window_tokens: SENTINEL_WINDOW,
                    },
                )
            }
        }

        fn counting_estimator() -> (
            Arc<crate::orchestrator::Orchestrator>,
            std::sync::Arc<std::sync::atomic::AtomicUsize>,
        ) {
            use crate::orchestrator::{flow_registry::FlowRegistry, Orchestrator};
            use crate::session::store::{migrate_add_session_events, SqliteEventStore};

            let conn = rusqlite::Connection::open_in_memory().unwrap();
            migrate_add_session_events(&conn).unwrap();
            let session_service = crate::session::in_process::InProcessActorSessionService::new(
                Arc::new(SqliteEventStore::new(conn)),
            );
            let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let orchestrator = Orchestrator::new(
                Arc::new(FlowRegistry::new(
                    crate::orchestrator::loader::load_presets().unwrap(),
                )),
                Arc::new(std::collections::HashMap::new()),
                Arc::new(session_service),
                crate::orchestrator::sandbox_factory::build_sandbox_factory(Arc::new(|_| {
                    unreachable!("context estimate does not start a sandbox")
                })),
                Arc::new(CountingEstimator(calls.clone())),
            );
            (Arc::new(orchestrator), calls)
        }

        /// `chat.context_estimate` discloses the addressed session's occupancy
        /// AND the model it is pinned to (`window_tokens`). The denial must
        /// stop the estimator from ever running — asserting only on the
        /// response would still pass if the estimate were computed and then
        /// thrown away, which is exactly the leak on the timing/cache side.
        #[tokio::test]
        async fn context_estimate_denies_a_foreign_session_without_running_the_estimator() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let alice_key = alice_session(&store).await;
            let (orchestrator, calls) = counting_estimator();

            let as_bob = CALLER_USER
                .scope(
                    Some("u-bob".to_string()),
                    handle_context_estimate(
                        request(
                            "chat.context_estimate",
                            json!({ "session_key": alice_key.to_key_string() }),
                        ),
                        orchestrator.clone(),
                        store.clone(),
                    ),
                )
                .await;
            assert!(as_bob.error.is_none(), "the denial is a null, not an error");
            assert_eq!(as_bob.result, Some(serde_json::Value::Null));
            assert_eq!(
                calls.load(std::sync::atomic::Ordering::SeqCst),
                0,
                "a denied estimate must not read the foreign session at all"
            );

            // The owner still gets the real numbers — this is what proves the
            // gate is a gate and not a blanket disable.
            let as_alice = CALLER_USER
                .scope(
                    Some("u-alice".to_string()),
                    handle_context_estimate(
                        request(
                            "chat.context_estimate",
                            json!({ "session_key": alice_key.to_key_string() }),
                        ),
                        orchestrator.clone(),
                        store.clone(),
                    ),
                )
                .await;
            assert_eq!(
                as_alice
                    .result
                    .as_ref()
                    .and_then(|r| r["window_tokens"].as_u64()),
                Some(u64::from(SENTINEL_WINDOW)),
                "the owner must still see her own pinned model's window"
            );
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        }

        /// The half `existing_session_is_visible` exists for: a session that
        /// has never been created is the ordinary fresh-composer case, not a
        /// denial. Turning it into one would blank the gauge for every new
        /// conversation — a regression that looks like the fix working.
        #[tokio::test]
        async fn context_estimate_still_answers_for_a_not_yet_created_session() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let (orchestrator, calls) = counting_estimator();

            let fresh = CALLER_USER
                .scope(
                    Some("u-bob".to_string()),
                    handle_context_estimate(
                        request(
                            "chat.context_estimate",
                            json!({ "session_key": "agent:neverwascreated:main" }),
                        ),
                        orchestrator,
                        store.clone(),
                    ),
                )
                .await;
            assert_eq!(
                fresh
                    .result
                    .as_ref()
                    .and_then(|r| r["window_tokens"].as_u64()),
                Some(u64::from(SENTINEL_WINDOW))
            );
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        }

        /// The denial shape is the one this method already had. A malformed
        /// key and a foreign key must serialize identically, so `null` cannot
        /// be read as "that key exists and is not yours".
        #[tokio::test]
        async fn a_denied_estimate_is_byte_identical_to_an_unresolvable_key() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let alice_key = alice_session(&store).await;
            let (orchestrator, _calls) = counting_estimator();

            let denied = CALLER_USER
                .scope(
                    Some("u-bob".to_string()),
                    handle_context_estimate(
                        request(
                            "chat.context_estimate",
                            json!({ "session_key": alice_key.to_key_string() }),
                        ),
                        orchestrator.clone(),
                        store.clone(),
                    ),
                )
                .await;
            let unparseable = CALLER_USER
                .scope(
                    Some("u-bob".to_string()),
                    handle_context_estimate(
                        request(
                            "chat.context_estimate",
                            json!({ "session_key": "not a real session key" }),
                        ),
                        orchestrator,
                        store.clone(),
                    ),
                )
                .await;
            assert_eq!(
                serde_json::to_string(&denied).unwrap(),
                serde_json::to_string(&unparseable).unwrap(),
            );
        }
    }
}
