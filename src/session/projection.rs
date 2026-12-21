//! Projects a session event stream into message-shaped views.
//!
//! Phase 1 bridge: `agent_loop` used to read `UnifiedMessage` arrays from
//! `SessionManager`; during the migration it reads events from `SessionService`
//! and projects them into the same shape here.

use crate::providers::adapter::ProviderResponse;
use crate::providers::message::{ContentBlock, UnifiedMessage};
use crate::providers::reasoning_replay::{ReasoningReplay, ThinkingOrigin};
use crate::session::events::{ErrorKind, MessageContent, SessionEvent, SessionEventRecord, TurnId};
use crate::session::tool_execution::{call_key, ToolExecutionEvidence, ToolExecutionState};
use serde_json::Value;
use std::collections::HashSet;

pub(crate) const PRIVATE_RESEARCH_PLACEHOLDER: &str =
    "Private research omitted. Open the original session to view it.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedRow {
    pub role: String,
    pub text: String,
    pub tool_call_id: Option<String>,
    pub tool_name: Option<String>,
    /// Who typed this, in a multi-human project room (spec §6.2). Carried here
    /// rather than resolved later because this projection is the ONLY place the
    /// event and the row exist at the same time — `MessageRecord` has no event
    /// to go back to.
    ///
    /// This is the *user-facing* half of the same fact the prompt renders as
    /// `[label]:`. The two are deliberately separate paths (CLAUDE.md §1: the
    /// `messages` table is what the USER sees, `session_events` is what the
    /// MODEL sees) and neither is derived from the other.
    pub author_user_id: Option<String>,
}

pub(crate) struct PendingReconciliations(HashSet<TurnId>);

impl PendingReconciliations {
    pub(crate) fn from_live(live: &[SessionEventRecord]) -> Self {
        let turns = live
            .iter()
            .rev()
            .take_while(|row| {
                !matches!(
                    row.event,
                    SessionEvent::TurnStarted { .. }
                        | SessionEvent::RunStarted { .. }
                        | SessionEvent::RunFinished { .. }
                )
            })
            .filter_map(|row| match row.event {
                SessionEvent::ScratchpadReconcile { turn_id, .. } => Some(turn_id),
                _ => None,
            })
            .collect();
        Self(turns)
    }

    pub(crate) fn take_for(&mut self, turn: &TurnId, synthetic: bool) -> Option<UnifiedMessage> {
        (!synthetic && self.0.remove(turn))
            .then(|| UnifiedMessage::user(crate::thinker::nudges::RECONCILE_REMINDER))
    }
}

/// Project a durable reply for the model, including any later execution receipt.
pub(crate) fn model_tool_reply(
    event: &SessionEvent,
    tool_name: &str,
    events: &[SessionEventRecord],
) -> Option<UnifiedMessage> {
    let (call_id, content, is_error) = match event {
        SessionEvent::ToolResult {
            call_id, output, ..
        } => {
            let mut content = vec![ContentBlock::Json {
                value: output.value.clone(),
            }];
            content.extend(
                output
                    .metadata
                    .images
                    .iter()
                    .map(|image| ContentBlock::Image {
                        data: image.data.clone(),
                        mime_type: image.mime_type.clone(),
                    }),
            );
            (call_id, content, false)
        }
        SessionEvent::ToolError {
            turn_id,
            call_id,
            error,
            delivery_unavailable,
            ..
        } => {
            let text = if *delivery_unavailable && !error.starts_with("SETTLEMENT RECORDED") {
                let key = (*turn_id, call_id.as_str());
                let mut evidence = ToolExecutionEvidence::default();
                for row in events
                    .iter()
                    .filter(|row| call_key(&row.event) == Some(key))
                {
                    evidence.observe(row.seq, &row.event);
                }
                match evidence.recovery_state(false) {
                    ToolExecutionState::Settled(settlement) => {
                        crate::session::boundary_repair::settlement_without_output(
                            tool_name, settlement,
                        )
                        .map_or_else(
                            || error.clone(),
                            |receipt| format!("{receipt}\nAt the time of delivery: {error}"),
                        )
                    }
                    _ => error.clone(),
                }
            } else {
                error.clone()
            };
            (
                call_id,
                vec![ContentBlock::Text {
                    text,
                    cache_control: None,
                }],
                true,
            )
        }
        _ => return None,
    };
    Some(UnifiedMessage::ToolResult {
        tool_call_id: call_id.clone(),
        tool_name: tool_name.to_owned(),
        content,
        is_error,
    })
}

/// Find the tool name strictly before an orphan reply in the same turn.
/// An early synthetic reply can have no request, so also consult the assistant
/// tool-use block. Providers such as Gemini need the actual function name.
pub(crate) fn resolve_tool_name<'a>(
    events: &'a [SessionEventRecord],
    before_idx: usize,
    turn: TurnId,
    call_id: &str,
) -> Option<&'a str> {
    let upper = before_idx.min(events.len());
    let slice = &events[..upper];
    slice
        .iter()
        .rev()
        .find_map(|r| match &r.event {
            SessionEvent::ToolCallRequested {
                turn_id,
                call_id: id,
                name,
                ..
            } if *turn_id == turn && id == call_id => Some(name.as_str()),
            _ => None,
        })
        .or_else(|| {
            slice.iter().rev().find_map(|r| match &r.event {
                SessionEvent::AssistantMessage {
                    turn_id, content, ..
                } if *turn_id == turn => content.blocks.iter().find_map(|b| {
                    let obj = b.as_object()?;
                    (obj.get("type").and_then(serde_json::Value::as_str) == Some("tool_use")
                        && obj.get("id").and_then(serde_json::Value::as_str) == Some(call_id))
                    .then(|| obj.get("name").and_then(serde_json::Value::as_str))
                    .flatten()
                }),
                _ => None,
            })
        })
}

/// Project one provider response into the durable assistant content shape.
///
/// The response carries the replay policy used for the actual request. This
/// helper intentionally projects through the typed `UnifiedMessage` policy so
/// persisted reasoning follows the same rules as outbound replay. An
/// unattested response has no policy and therefore uses `Drop`.
#[must_use]
pub(crate) fn project_assistant_response(
    response: &ProviderResponse,
    text: String,
    blocks: Vec<Value>,
) -> MessageContent {
    let policy = response.reasoning_replay.unwrap_or(ReasoningReplay::Drop);
    let signature_only = policy == ReasoningReplay::ResponsesEncrypted
        && !response.tool_calls.is_empty()
        && ThinkingOrigin::of(response.thinking_signature.as_deref())
            == ThinkingOrigin::ResponsesEncrypted;
    let mut policy_content = Vec::with_capacity(
        usize::from(!text.is_empty())
            + response.tool_calls.len()
            + usize::from(response.thinking.is_some() || signature_only),
    );
    if !text.is_empty() {
        policy_content.push(ContentBlock::Text {
            text: text.clone(),
            cache_control: None,
        });
    }
    policy_content.extend(
        response
            .tool_calls
            .iter()
            .map(|call| ContentBlock::ToolCall {
                id: call.id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
                thought_signature: call.thought_signature.clone(),
            }),
    );
    if response.thinking.is_some() || signature_only {
        policy_content.push(ContentBlock::Thinking {
            thinking: response.thinking.clone().unwrap_or_default(),
            signature: response.thinking_signature.clone(),
            earlier_turn: false,
        });
    }

    let message = UnifiedMessage::Assistant {
        content: policy_content,
    };
    let projected = policy.project_message(&message);
    let mut projected_thinking = None;
    let mut projected_signature = None;
    if let Some(projected) = projected.as_deref() {
        for block in projected.content_blocks() {
            if let ContentBlock::Thinking {
                thinking,
                signature,
                ..
            } = block
            {
                // Do not persist a synthetic `fill_missing` placeholder. Only
                // the reasoning produced by this response may enter the log.
                if response.thinking.is_some() || signature_only {
                    projected_thinking = response.thinking.as_ref().map(|_| thinking.clone());
                    projected_signature = signature.clone();
                }
            }
        }
    }

    MessageContent {
        text,
        // These are the original public session blocks. They intentionally
        // bypass ContentBlock serde: legacy `tool_use` JSON and Gemini
        // `thought_signature` are protocol-shaped persistence data.
        blocks,
        thinking: projected_thinking,
        thinking_signature: projected_signature,
    }
}

/// Raw retains the whole replay record, including call arguments and attachments.
/// A checkpoint can refer to an unmarked legacy summary by its turn id.
pub(super) fn is_raw_original(
    event: &SessionEvent,
    summaries: &std::collections::HashSet<uuid::Uuid>,
) -> bool {
    match event {
        SessionEvent::SystemMessage {
            turn_id, content, ..
        } => !summaries.contains(turn_id) && !crate::context::compact::is_summary_text(content),
        SessionEvent::UserMessage { .. }
        | SessionEvent::AssistantMessage { .. }
        | SessionEvent::ToolCallRequested { .. }
        | SessionEvent::ToolResult { .. }
        | SessionEvent::ToolError { .. }
        | SessionEvent::ToolCallDenied { .. } => true,
        _ => false,
    }
}

/// Pure map: one session event → at most one projected message row.
/// Internal markers (turn/run/llm/budget/session lifecycle) yield None.
#[must_use]
pub fn project_row(event: &SessionEvent) -> Option<ProjectedRow> {
    let plain = |role: &str, text: String| ProjectedRow {
        role: role.into(),
        text,
        tool_call_id: None,
        tool_name: None,
        author_user_id: None,
    };
    match event {
        SessionEvent::UserMessage {
            content,
            author_user_id,
            ..
        } => Some(ProjectedRow {
            // rust-doctor-disable-next-line excessive-clone
            author_user_id: author_user_id.clone(),
            ..plain("user", content.text.clone())
        }),
        SessionEvent::AssistantMessage { content, .. } => {
            // rust-doctor-disable-next-line excessive-clone
            Some(plain("assistant", content.text.clone()))
        }
        // rust-doctor-disable-next-line excessive-clone
        SessionEvent::SystemMessage { content, .. } => Some(plain("system", content.clone())),
        SessionEvent::ToolCallRequested { call_id, name, .. } => Some(ProjectedRow {
            role: "tool".into(),
            text: String::new(),
            // rust-doctor-disable-next-line excessive-clone
            tool_call_id: Some(call_id.clone()),
            // rust-doctor-disable-next-line excessive-clone
            tool_name: Some(name.clone()),
            author_user_id: None,
        }),
        SessionEvent::ToolResult {
            call_id, output, ..
        } => Some(ProjectedRow {
            role: "tool".into(),
            text: output.value.to_string(),
            // rust-doctor-disable-next-line excessive-clone
            tool_call_id: Some(call_id.clone()),
            tool_name: None,
            author_user_id: None,
        }),
        SessionEvent::ToolError { call_id, error, .. } => Some(ProjectedRow {
            role: "tool".into(),
            // rust-doctor-disable-next-line excessive-clone
            text: error.clone(),
            // rust-doctor-disable-next-line excessive-clone
            tool_call_id: Some(call_id.clone()),
            tool_name: None,
            author_user_id: None,
        }),
        // A refusal receipt. `system` is what makes it a centred notice rather
        // than a bubble attributed to somebody — nobody said this, the run did.
        // The text the user already saw live on the `RunError` frame, so this
        // discloses nothing new; it only survives the reload.
        //
        // The label is matched off `kind`, not prefixed blind: a second kind
        // must pick its own wording rather than inherit this one's.
        SessionEvent::Error { kind, message, .. } => {
            let label = match kind {
                ErrorKind::Subagent => "Sub-agent failed",
                ErrorKind::Guardrail => "Input blocked",
                // §5.4: a pre-seed hook seam stopped the run before it started
                // (the set of seams is derived by `run_loop::hook_stop_tests::
                // every_pre_seed_hook_exit_journals_the_stop`); the message is
                // the hook's own stop/deny text. On the prevent_continuation
                // arm this row is the only thing the user ever sees of it.
                ErrorKind::HookStop => "Stopped by hook",
            };
            Some(plain("system", format!("{label}: {message}")))
        }
        _ => None,
    }
}

/// Row id a projected row carries: `"{session_key}:{seq}"`, where `seq` is the
/// source event's seq. This is the ONLY correlation between a projection row
/// and the event it came from — there is no source-seq column in the file
/// backend's transcript.
#[must_use]
pub fn row_id(session_key: &str, seq: u64) -> String {
    format!("{session_key}:{seq}")
}

/// Older projections kept request arguments in the body. Only request rows
/// carry a tool name, so their public transcript body must be redacted.
pub(crate) fn redact_projected_tool_request(
    role: &str,
    tool_name: Option<&str>,
    content: String,
) -> String {
    if role == "tool" && tool_name.is_some() {
        String::new()
    } else {
        content
    }
}

/// Inverse of [`row_id`]: recover the source event seq from a projected row id.
///
/// Returns `Some(seq)` only when the prefix equals `session_key` exactly, so
/// rows that were not written by the projector (boot-time orphan notices,
/// legacy / pre-SSOT transcripts) report `None` and are left alone by
/// seq-scoped deletes. `session_key` may itself contain `':'`; the split is on
/// the LAST `':'`, which is the separator [`row_id`] appended.
#[must_use]
pub fn parse_source_seq(id: &str, session_key: &str) -> Option<u64> {
    let (prefix, suffix) = id.rsplit_once(':')?;
    if prefix != session_key {
        return None;
    }
    suffix.parse::<u64>().ok()
}

/// The order a transcript is READ in, given rows stored in INSERT order.
///
/// # Why insert order stopped being the answer
///
/// A projected row's place in the conversation is its source event's seq; the
/// row's position in the store is the order it was appended. The two agreed
/// for as long as the projector only ever appended ABOVE the newest seq it had
/// written — an agreement by coincidence, not by construction. The seq-set
/// heal (`session_projector`) fills holes BELOW the newest row, so a message
/// recovered after a crash appended last and read last: it surfaced at the
/// bottom of the transcript instead of where it was said.
///
/// So order by the seq, in the one index space that owns the fact.
///
/// # Rows that have no seq
///
/// Not every row is projected. Legacy (pre-SSOT) transcripts have no seqs at
/// all, and boot-time orphan notices are appended directly into a live
/// session. Those rows have no position in seq space — the only position they
/// ever had is where they landed among their neighbours, so each takes the seq
/// of the newest projected row that PRECEDED it. A row with nothing projected
/// before it anchors to `None`, which sorts first and keeps a legacy prefix at
/// the head of a session that was later event-sourced.
///
/// Ties keep insert order: the sort is stable, deliberately, because that is
/// the only ordering two rows sharing an anchor ever had.
///
/// # The SQL spelling of this same rule
///
/// [`TRANSCRIPT_ANCHOR_SQL`] is this function pushed down into SQLite, and it
/// lives in this file for exactly that reason — two spellings of one rule in
/// two files drift, and the last time these two backends answered differently
/// about a row id it cost a whole class of readers their source seq. The
/// cross-backend equivalence is pinned by `cross_backend_tests`, not by this
/// paragraph.
pub fn order_by_source_seq<T>(rows: &mut Vec<T>, seq_of: impl Fn(&T) -> Option<u64>) {
    let mut newest_before: Option<u64> = None;
    let mut anchored: Vec<(Option<u64>, T)> = std::mem::take(rows)
        .into_iter()
        .map(|row| {
            let anchor = match seq_of(&row) {
                Some(seq) => {
                    newest_before = newest_before.max(Some(seq));
                    Some(seq)
                }
                // `newest_before`, NOT this row's absent seq: an unprojected
                // row inherits the position it was inserted at.
                None => newest_before,
            };
            (anchor, row)
        })
        .collect();
    // Stable: equal anchors stay in insert order, matching the `, id` tail of
    // the SQL below. `None` sorts before `Some`, matching SQLite's NULLS FIRST
    // on an ASC ordering.
    anchored.sort_by_key(|(anchor, _)| *anchor);
    rows.extend(anchored.into_iter().map(|(_, row)| row));
}

/// [`order_by_source_seq`]'s anchor, as a SQL expression over `messages`.
///
/// Selected as `anchor` by the transcript reads, which then `ORDER BY anchor,
/// id` (ASC) or `ORDER BY anchor DESC, id DESC` (taking the trailing N). The
/// window frame is STRICTLY PRECEDING on purpose: an unbounded frame that
/// included the current row would return the running maximum, which for a
/// healed row — the whole reason this exists — is some later seq rather than
/// its own.
///
/// No `PARTITION BY`: every reader applies `WHERE session_key = ?` first, so
/// the window already sees exactly one session's rows.
pub const TRANSCRIPT_ANCHOR_SQL: &str = "COALESCE(source_seq, MAX(source_seq) OVER (\
     ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING))";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::events::{MessageContent, TurnTrigger};

    #[test]
    fn row_id_round_trips_through_parse_source_seq() {
        let key = "agent:main:reflect";
        let id = row_id(key, 42);
        assert_eq!(id, "agent:main:reflect:42");
        assert_eq!(parse_source_seq(&id, key), Some(42));
    }

    #[test]
    fn parse_source_seq_rejects_foreign_ids() {
        // Boot-time orphan notice / legacy rows carry no projector id.
        assert_eq!(parse_source_seq("orphan-1", "agent:main"), None);
        assert_eq!(parse_source_seq("other:7", "agent:main"), None);
        assert_eq!(parse_source_seq("agent:main:xyz", "agent:main"), None);
    }

    #[test]
    fn project_assistant_response_preserves_legacy_tool_use_blocks_verbatim() {
        let blocks = vec![serde_json::json!({
            "type": "tool_use",
            "id": "call-1",
            "name": "search",
            "input": {"q": "rust"},
            "thought_signature": "gemini-sig",
        })];
        let response = ProviderResponse {
            tool_calls: vec![crate::providers::adapter::NativeToolCall {
                id: "call-1".into(),
                name: "search".into(),
                arguments: serde_json::json!({"q": "rust"}),
                thought_signature: Some("gemini-sig".into()),
            }],
            thinking: Some("signed reasoning".into()),
            thinking_signature: Some("anthropic-sig".into()),
            reasoning_replay: Some(
                crate::providers::reasoning_replay::ReasoningReplay::AnthropicSigned {
                    strip_earlier_turns: false,
                },
            ),
            ..Default::default()
        };

        let projected = project_assistant_response(&response, "answer".into(), blocks.clone());
        assert_eq!(projected.text, "answer");
        assert_eq!(projected.blocks, blocks);
        assert_eq!(projected.thinking.as_deref(), Some("signed reasoning"));
        assert_eq!(
            projected.thinking_signature.as_deref(),
            Some("anthropic-sig")
        );
    }

    #[test]
    fn project_signature_only_responses_preserves_only_attested_tool_signature() {
        let signature = "{\"id\":\"rs_1\",\"ec\":\"encrypted\"}\n";
        let blocks = vec![serde_json::json!({
            "type": "tool_use", "id": "c1", "name": "search", "input": {"q": "rust"},
        })];
        let call = crate::providers::adapter::NativeToolCall {
            id: "c1".into(),
            name: "search".into(),
            arguments: serde_json::json!({"q": "rust"}),
            thought_signature: None,
        };
        for (policy, tool_turn, origin, keep) in [
            (
                Some(ReasoningReplay::ResponsesEncrypted),
                true,
                Some(signature),
                true,
            ),
            (
                Some(ReasoningReplay::ResponsesEncrypted),
                false,
                Some(signature),
                false,
            ),
            (
                Some(ReasoningReplay::ResponsesEncrypted),
                true,
                Some("ordinary-sig"),
                false,
            ),
            (Some(ReasoningReplay::ResponsesEncrypted), true, None, false),
            (Some(ReasoningReplay::Drop), true, Some(signature), false),
            (
                Some(ReasoningReplay::default()),
                true,
                Some(signature),
                false,
            ),
            (None, true, Some(signature), false),
        ] {
            let response = ProviderResponse {
                thinking: None,
                thinking_signature: origin.map(str::to_string),
                reasoning_replay: policy,
                tool_calls: if tool_turn {
                    vec![call.clone()]
                } else {
                    vec![]
                },
                ..Default::default()
            };
            let raw_blocks = if tool_turn { blocks.clone() } else { vec![] };
            let projected =
                project_assistant_response(&response, String::new(), raw_blocks.clone());
            assert_eq!(projected.thinking, None);
            assert_eq!(
                projected.thinking_signature.as_deref(),
                keep.then_some(signature)
            );
            assert_eq!(projected.blocks, raw_blocks);
            assert!(projected.text.is_empty());
            let row = project_row(&SessionEvent::AssistantMessage {
                turn_id: uuid::Uuid::new_v4(),
                content: projected,
                usage: None,
                at: 0,
                model: None,
                model_provider: None,
                model_generation: None,
            })
            .unwrap();
            assert!(
                row.text.is_empty(),
                "Core signature must not enter public text"
            );
        }
    }

    #[test]
    fn project_assistant_response_drops_unattested_thinking_but_keeps_public_blocks() {
        let blocks = vec![serde_json::json!({
            "type": "tool_use",
            "id": "legacy",
            "name": "tool",
            "input": {"value": 1},
        })];
        let response = ProviderResponse {
            thinking: Some("must not persist".into()),
            thinking_signature: Some("bad-origin".into()),
            ..Default::default()
        };

        let projected = project_assistant_response(&response, String::new(), blocks.clone());
        assert!(projected.text.is_empty());
        assert_eq!(projected.blocks, blocks);
        assert_eq!(projected.thinking, None);
        assert_eq!(projected.thinking_signature, None);
    }

    #[test]
    fn project_assistant_response_keeps_thinking_only_response_empty() {
        let response = ProviderResponse {
            thinking: Some("internal only".into()),
            reasoning_replay: Some(crate::providers::reasoning_replay::ReasoningReplay::Drop),
            ..Default::default()
        };

        let projected = project_assistant_response(&response, String::new(), Vec::new());
        assert!(projected.text.is_empty());
        assert!(projected.blocks.is_empty());
        assert_eq!(projected.thinking, None);
    }
    #[test]
    fn project_row_maps_message_and_tool_events() {
        let tid = uuid::Uuid::new_v4();
        let user = SessionEvent::UserMessage {
            turn_id: tid,
            content: MessageContent {
                text: "hi".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: 1,
            synthetic: false,
            author_user_id: None,
        };
        let r = project_row(&user).unwrap();
        assert_eq!(r.role, "user");
        assert_eq!(r.text, "hi");

        let call = SessionEvent::ToolCallRequested {
            identity: None,
            turn_id: tid,
            call_id: "c1".into(),
            name: "bash_exec".into(),
            input: serde_json::json!({"cmd": "ls"}),
            at: 2,
        };
        let r = project_row(&call).unwrap();
        assert_eq!(r.role, "tool");
        assert!(
            r.text.is_empty(),
            "tool request input stays in the event log"
        );
        assert_eq!(r.tool_call_id.as_deref(), Some("c1"));
        assert_eq!(r.tool_name.as_deref(), Some("bash_exec"));

        // internal markers not projected
        assert!(project_row(&SessionEvent::TurnStarted {
            turn_id: tid,
            trigger: TurnTrigger::UserMessage,
            at: 3
        })
        .is_none());
    }

    /// A refusal receipt is user-facing: it becomes a `system` row carrying a
    /// label the reader can act on, plus the reason verbatim. Without the row
    /// the durable receipt never reaches `chat.history`, which is the only
    /// thing a reloading client reads.
    #[test]
    fn project_row_labels_a_refusal_receipt_for_the_reader() {
        let row = project_row(&SessionEvent::Error {
            turn_id: None,
            kind: ErrorKind::Guardrail,
            message: "blocked by pii guardrail".into(),
            recoverable: false,
            at: 0,
        })
        .expect("a refusal receipt must be visible to the user");
        assert_eq!(row.role, "system");
        assert_eq!(row.text, "Input blocked: blocked by pii guardrail");
    }

    /// The hook-stop receipt (§5.4) is the second `ErrorKind` and picks its
    /// own label: a reader must be able to tell "a hook stopped this" from
    /// "the input was screened out", because the fix is different (edit the
    /// hook vs. rephrase the message).
    #[test]
    fn project_row_labels_a_hook_stop_receipt() {
        let row = project_row(&SessionEvent::Error {
            turn_id: None,
            kind: ErrorKind::HookStop,
            message: "halted".into(),
            recoverable: false,
            at: 0,
        })
        .expect("a hook-stop receipt must be visible to the user");
        assert_eq!(row.role, "system");
        assert_eq!(row.text, "Stopped by hook: halted");
    }
}

#[cfg(test)]
mod transcript_order_tests {
    use super::order_by_source_seq;

    /// `(seq, label)` in the order the rows were appended.
    fn ordered(rows: &[(Option<u64>, &str)]) -> Vec<String> {
        let mut v: Vec<(Option<u64>, String)> =
            rows.iter().map(|(s, l)| (*s, (*l).to_string())).collect();
        order_by_source_seq(&mut v, |(seq, _)| *seq);
        v.into_iter().map(|(_, l)| l).collect()
    }

    /// The heal shape: a row for seq 3 appended after seqs 4 and 5 belongs
    /// back between them, not at the end where it was written.
    #[test]
    fn a_seq_appended_out_of_order_sorts_back_into_place() {
        assert_eq!(
            ordered(&[
                (Some(1), "a"),
                (Some(2), "b"),
                (Some(4), "d"),
                (Some(5), "e"),
                (Some(3), "c"),
            ]),
            vec!["a", "b", "c", "d", "e"]
        );
    }

    /// An unprojected row anchors to the newest seq BEFORE it — the position
    /// it was inserted at — so it neither drifts to the end nor jumps to the
    /// front. The frame is strictly preceding for this reason: a running
    /// maximum that included the current row would place the healed row of the
    /// previous test at the tail, exactly where the defect had it.
    #[test]
    fn an_unprojected_row_keeps_the_place_it_was_inserted_at() {
        assert_eq!(
            ordered(&[
                (Some(1), "a"),
                (Some(2), "b"),
                (None, "notice"),
                (Some(3), "c"),
            ]),
            vec!["a", "b", "notice", "c"]
        );
    }

    /// Nothing projected yet: the anchor is `None`, which sorts first and so
    /// keeps a legacy prefix at the head of a session that was event-sourced
    /// later. Sorting unprojected rows to the END would reverse this
    /// conversation.
    #[test]
    fn an_unprojected_prefix_sorts_before_everything_seq_bearing() {
        assert_eq!(
            ordered(&[(None, "old-1"), (None, "old-2"), (Some(9), "new")]),
            vec!["old-1", "old-2", "new"]
        );
    }

    /// No seqs at all is a legacy transcript, and the only order it ever had
    /// is the one it is already in. Every anchor ties, so this is the case
    /// that fails the moment the sort stops being stable.
    #[test]
    fn a_transcript_with_no_seqs_is_left_exactly_as_it_came() {
        assert_eq!(
            ordered(&[(None, "c"), (None, "a"), (None, "b")]),
            vec!["c", "a", "b"]
        );
    }

    /// Two rows sharing an anchor — the row that owns the seq, and the
    /// unprojected row that inherited it — stay in insert order. This is the
    /// `, id` tail of the SQL, and the reason the sort is stable rather than
    /// merely correct on distinct keys.
    #[test]
    fn rows_sharing_an_anchor_keep_insert_order() {
        assert_eq!(
            ordered(&[(Some(2), "owner"), (None, "first"), (None, "second")]),
            vec!["owner", "first", "second"]
        );
    }
}

/// The two spellings of the transcript's order, run over the same rows.
///
/// [`order_by_source_seq`] (the file backend's half) and
/// [`TRANSCRIPT_ANCHOR_SQL`] (the SQLite backend's half) are one rule written
/// twice in two languages. Until this module existed, their agreement was a
/// doc comment: believed, argued for, never executed. Every fixture below
/// goes through BOTH implementations over an identical set of rows, and the
/// two orderings must come out identical, row for row — the fixtures are
/// chosen to exercise exactly the shapes where the two spellings could
/// silently part company (healed rows, NULL anchors, duplicate seqs, ties).
#[cfg(test)]
mod cross_backend_tests {
    use super::{order_by_source_seq, TRANSCRIPT_ANCHOR_SQL};

    /// An in-memory `messages` table holding the slice of the real schema the
    /// anchor expression reads: `id` (insert order, AUTOINCREMENT like the
    /// production table), `session_key` (the predicate every reader applies
    /// first — the window has no `PARTITION BY` because of it), and
    /// `source_seq` (the projector's stamp, NULL for unprojected rows).
    /// `content` carries the fixture label so a failure reads as the
    /// permutation the two backends disagreed on.
    fn seeded_db(rows: &[(Option<u64>, &str)]) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().expect("in-memory sqlite");
        conn.execute_batch(
            "CREATE TABLE messages (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 session_key TEXT NOT NULL,
                 content TEXT NOT NULL,
                 source_seq INTEGER
             );",
        )
        .expect("create messages");
        let mut insert = conn
            .prepare("INSERT INTO messages (session_key, content, source_seq) VALUES ('s', ?1, ?2)")
            .expect("prepare insert");
        for (seq, label) in rows {
            let seq = seq.map(|s| i64::try_from(s).expect("fixture seq fits in i64"));
            insert
                .execute(rusqlite::params![*label, seq])
                .expect("insert fixture row");
        }
        // The prepared statement borrows `conn`; end the borrow before
        // handing the connection to the caller.
        drop(insert);
        conn
    }

    fn run_sql(conn: &rusqlite::Connection, select: &str) -> Vec<String> {
        let mut stmt = conn.prepare(select).expect("prepare select");
        stmt.query_map([], |row| row.get::<_, String>(0))
            .expect("run select")
            .collect::<Result<Vec<_>, _>>()
            .expect("decode rows")
    }

    /// The SQL half, in `history_sql`'s unlimited shape verbatim: the anchor
    /// computed in an inner SELECT over one session's rows, the ordering
    /// applied OUTSIDE that subquery, ties broken by `id`.
    fn sql_order(rows: &[(Option<u64>, &str)]) -> Vec<String> {
        let conn = seeded_db(rows);
        run_sql(
            &conn,
            &format!(
                "SELECT content FROM ( \
                     SELECT id, content, {TRANSCRIPT_ANCHOR_SQL} AS anchor \
                     FROM messages WHERE session_key = 's' \
                 ) ORDER BY anchor ASC, id ASC"
            ),
        )
    }

    /// The Rust half, as the file backend runs it over `transcript.jsonl`:
    /// rows arrive in append order, each carrying the seq its id encoded.
    fn rust_order(rows: &[(Option<u64>, &str)]) -> Vec<String> {
        let mut v: Vec<(Option<u64>, String)> =
            rows.iter().map(|(s, l)| (*s, (*l).to_string())).collect();
        order_by_source_seq(&mut v, |(seq, _)| *seq);
        v.into_iter().map(|(_, l)| l).collect()
    }

    /// One fixture, both spellings, one assertion. `case` names the shape so
    /// a failure says WHICH conversation the backends disagree about, not
    /// merely that one exists.
    fn assert_backends_agree(case: &str, rows: &[(Option<u64>, &str)]) {
        assert_eq!(
            rust_order(rows),
            sql_order(rows),
            "Rust and SQL spellings of the transcript order disagree on `{case}`"
        );
    }

    /// The equivalence corpus. Every shape where the two implementations
    /// could plausibly diverge: NULL-anchor placement (SQLite NULLS FIRST vs
    /// `None < Some`), the running maximum behind `newest_before` (window
    /// frame vs `Option::max`), tie-breaking (stable sort vs `, id`), and the
    /// healed row the whole rule exists for.
    #[test]
    fn both_spellings_agree_on_every_fixture_shape() {
        let cases: &[(&str, &[(Option<u64>, &str)])] = &[
            // Nothing in the store: both backends serve the empty transcript.
            ("empty store", &[]),
            // One projected row: no anchor arithmetic to do at all.
            ("single projected row", &[(Some(1), "a")]),
            // One unprojected row: anchor None/NULL, still the only row.
            ("single unprojected row", &[(None, "a")]),
            // The pre-heal world, where insert order and seq order coincide.
            (
                "plain ascending",
                &[(Some(1), "a"), (Some(2), "b"), (Some(3), "c")],
            ),
            // A legacy prefix: rows with no seq anchor to None/NULL, which
            // sorts first on BOTH sides (SQLite NULLS FIRST, `None < Some`).
            (
                "unprojected prefix",
                &[(None, "old-1"), (None, "old-2"), (Some(9), "new")],
            ),
            // An unprojected row at the very end inherits the largest
            // running anchor there is — `newest_before.max(Some(seq))` vs
            // the window's MAX, both pinned at the top of seq space.
            (
                "unprojected tail",
                &[(Some(1), "a"), (Some(2), "b"), (None, "tail")],
            ),
            // Insert order is the exact inverse of seq order: the sort, not
            // the log, decides everything.
            (
                "insert order reversed from seq order",
                &[(Some(5), "a"), (Some(3), "b"), (Some(1), "c")],
            ),
            // The heal: seq 3 appended after 4 and 5 belongs between them.
            (
                "healed gap",
                &[
                    (Some(1), "a"),
                    (Some(2), "b"),
                    (Some(4), "d"),
                    (Some(5), "e"),
                    (Some(3), "healed"),
                ],
            ),
            // The non-monotonic case the audit flagged. After the heal the
            // running maximum does NOT drop back to 3: the notice after the
            // healed row anchors to 5 (`newest_before.max(Some(3))` keeps 5;
            // the window's MAX over {1,2,4,5,3} is 5). Three rows tie at
            // anchor 5 and must fall to the id/insert-order tie-break.
            (
                "healed gap with unprojected rows around it",
                &[
                    (Some(1), "a"),
                    (Some(2), "b"),
                    (Some(4), "d"),
                    (Some(5), "e"),
                    (None, "mid-notice"),
                    (Some(3), "healed"),
                    (None, "late-notice"),
                ],
            ),
            // One seq stamped on two rows: both anchor identically, and the
            // tie must resolve to insert order on both sides.
            (
                "duplicate seq",
                &[(Some(2), "a"), (Some(2), "b"), (Some(3), "c")],
            ),
            // The duplicate straddling an unprojected row: three different
            // anchor sources (own seq, inherited seq, own seq) land on the
            // same value, so ONLY the tie-break orders them.
            (
                "duplicate seq around an unprojected row",
                &[(Some(2), "a"), (None, "n"), (Some(2), "b")],
            ),
            // Kitchen sink: unprojected prefix, ascending run, unprojected
            // mid-row, healed row — every rule in one conversation.
            (
                "everything at once",
                &[
                    (None, "legacy"),
                    (Some(2), "a"),
                    (Some(4), "c"),
                    (None, "notice"),
                    (Some(3), "healed"),
                ],
            ),
        ];
        for (case, rows) in cases {
            assert_backends_agree(case, rows);
        }
    }

    /// Agreement is necessary but not sufficient — two implementations can
    /// agree on the WRONG answer. The healed gap is the row shape the anchor
    /// exists for, so pin its absolute order on each spelling separately.
    #[test]
    fn the_healed_row_sorts_back_where_it_was_said_on_both_backends() {
        let fixture: &[(Option<u64>, &str)] = &[
            (Some(1), "a"),
            (Some(2), "b"),
            (Some(4), "d"),
            (Some(5), "e"),
            (Some(3), "healed"),
        ];
        let expected = vec!["a", "b", "healed", "d", "e"];
        assert_eq!(rust_order(fixture), expected, "Rust spelling");
        assert_eq!(sql_order(fixture), expected, "SQL spelling");
    }

    /// The readers rarely want the whole transcript; they want its tail.
    /// `history_sql`'s limited arm takes the trailing N by `ORDER BY anchor
    /// DESC, id DESC LIMIT n` and re-sorts ASC, while the file backend sorts
    /// everything ASC and drops the prefix. The two select the same SET only
    /// because `(anchor, id)` is a total order — a healed row inside the
    /// window is exactly where "last N appended" and "last N of the
    /// conversation" stop being the same question, so pin that both
    /// spellings keep answering the second one.
    #[test]
    fn taking_the_trailing_n_selects_the_same_rows_on_both_backends() {
        let fixture: &[(Option<u64>, &str)] = &[
            (Some(1), "a"),
            (Some(2), "b"),
            (Some(4), "d"),
            (Some(5), "e"),
            (None, "notice"),
            (Some(3), "healed"),
        ];
        const N: usize = 3;

        // SQL: `history_sql(Some(n))`'s shape verbatim — inner DESC/LIMIT,
        // outer ASC re-sort.
        let conn = seeded_db(fixture);
        let sql_tail = run_sql(
            &conn,
            &format!(
                "SELECT content FROM ( \
                     SELECT * FROM ( \
                         SELECT id, content, {TRANSCRIPT_ANCHOR_SQL} AS anchor \
                         FROM messages WHERE session_key = 's' \
                     ) ORDER BY anchor DESC, id DESC LIMIT {N} \
                 ) ORDER BY anchor ASC, id ASC"
            ),
        );

        // Rust: the file backend's `split_off(len - n)` after the full sort.
        let mut rust_tail = rust_order(fixture);
        if rust_tail.len() > N {
            rust_tail = rust_tail.split_off(rust_tail.len() - N);
        }

        // Anchors: a=1, b=2, d=4, e=5, notice=5, healed=3 — the full order is
        // a, b, healed, d, e, notice, so the trailing 3 are d, e, notice.
        let expected = vec!["d", "e", "notice"];
        assert_eq!(
            rust_tail, expected,
            "Rust spelling (sort, then drop prefix)"
        );
        assert_eq!(sql_tail, expected, "SQL spelling (DESC LIMIT, then ASC)");
    }
}
