//! NSH Chat's transport-neutral state and render patches.

use std::collections::{HashMap, HashSet, VecDeque};

use aleph_protocol::chat_transcript::{ChatToolChange, ChatToolDelta, ChatTranscriptDetails};
use aleph_protocol::plan::{snapshot_from_tool_output, PlanSnapshot};
use aleph_protocol::session_thread::{
    ChatHistoryScrollbackResponse as ScrollbackPage, ScrollbackStatus,
};
use aleph_protocol::workbench::answer::{PresentedAnswer, CHAT_ANSWER_TOPIC};
use aleph_protocol::{AgentTraceEvent, AgentTraceToolResult, StreamEvent};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::session_plan::{PlanEffect, PlanInput, PlanView};
use crate::subagent_tree::SubagentActivity;

use super::{Change, RowBody, RowStatus, StepStatus, Transcript, TranscriptEntry};

#[path = "chat_panel_answers.rs"]
mod answers;
use answers::{AnswerScope, LiveAnswer};

#[path = "chat_panel_evidence.rs"]
mod evidence;

#[path = "chat_panel_feedback.rs"]
mod feedback;

#[path = "chat_panel_groups.rs"]
mod groups;
use groups::{GroupChanges, GroupEntry, GroupProjection};

const EARLY_FRAMES: usize = 64;
const EARLY_BYTES: usize = 256 * 1024;
const EARLY_AGE_MS: u64 = 10_000;
const UNCONFIRMED_RUN_LIMIT: usize = 8;

#[derive(Default)]
pub struct ChatState {
    session: String,
    answer_scope: AnswerScope,
    live: Option<LiveRun>,
    sealed: VecDeque<LiveRun>,
    dropped_unconfirmed: bool,
    pending: Option<PendingSend>,
    last_ended: Option<String>,
    intermediate_run: Option<IntermediateRun>,
    committed: Vec<Message>,
    evidence: evidence::Evidence,
    feedback_grant: String,
    review_grant: String,
    replay: HashMap<String, ReplayDetail>,
    scrollback: Option<ScrollbackPage>,
    needs_latest: bool,
    scrollback_reset: bool,
    committed_diffs: HashMap<String, RowBody>,
    plan: PlanView,
    plan_generation: u64,
    activity: SubagentActivity,
    generation: u64,
    groups: GroupProjection,
}

struct IntermediateRun {
    id: String,
    // A late replacement can invalidate the proof without revoking text admission.
    sources: Option<HashSet<u64>>,
}

struct LiveRun {
    id: String,
    fold: Transcript,
    answer: LiveAnswer,
    can_bridge_commit: bool,
    intermediate_sources: HashSet<u64>,
    text_keys: HashMap<String, String>,
    omitted: HashSet<String>,
    last_seq: Option<u64>,
    missing_prefix: bool,
    can_resume: bool,
    detached: bool,
    prompt: Option<Prompt>,
}

struct Prompt {
    key: String,
    text: String,
}

struct PendingSend {
    prompt: Prompt,
    started_ms: u64,
    held: Vec<ChatFrame>,
    bytes: usize,
    incomplete: bool,
    /// `stream.run_joined` frames seen before the send reply. Kept apart from
    /// `held`: a handoff is the only frame a folded send ever gets, so the
    /// byte budget and the age limit must not drop it.
    handoffs: Vec<ChatFrame>,
}

#[derive(Deserialize)]
struct History {
    session_key: String,
    canonical_session_key: Option<String>,
    #[serde(default, deserialize_with = "answers::optional")]
    session_instance: Option<String>,
    messages: Vec<Message>,
    active_run: Option<String>,
    scrollback: Option<ScrollbackPage>,
    #[serde(default)]
    live_status_stale: bool,
    terminal_run: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    tool_call: Option<Box<Value>>,
    #[serde(skip)]
    evidence_call: Option<evidence::Call>,
    #[serde(skip)]
    evidence_suspended: bool,
    #[serde(default, deserialize_with = "feedback::optional")]
    workspace_feedback: Option<feedback::Feedback>,
    #[serde(default, deserialize_with = "answers::optional")]
    source_seq: Option<u64>,
    #[serde(default, deserialize_with = "answers::optional")]
    answer: Option<Box<PresentedAnswer>>,
    message_id: Option<String>,
    role: String,
    content: String,
    timestamp: Option<String>,
    run_id: Option<String>,
}

impl Message {
    fn text_row(
        &self,
        key: String,
        settled: bool,
        evidence: Vec<evidence::Reference>,
        workspace_feedback: Option<feedback::Counts>,
    ) -> Row {
        let assistant_run_id = self
            .run_id
            .clone()
            .filter(|run| self.role == "assistant" && !run.is_empty());
        Row::Text {
            key,
            role: self.role.clone(),
            text: self.content.clone(),
            evidence,
            workspace_feedback,
            streaming: false,
            settled_run_id: assistant_run_id.clone().filter(|_| settled),
            assistant_run_id,
        }
    }

    fn history_key(&self, paged: bool, occurrences: &mut HashMap<String, usize>) -> String {
        if let Some(id) = self.message_id.as_deref().filter(|_| paged) {
            format!("history/id/{id}")
        } else {
            let base = format!(
                "history/{}/{}/{}",
                self.run_id.as_deref().unwrap_or(""),
                self.role,
                self.timestamp.as_deref().unwrap_or("")
            );
            let occurrence = occurrences.entry(base.clone()).or_default();
            let key = format!("{base}/{occurrence}");
            *occurrence += 1;
            key
        }
    }
}

struct ReplayDetail {
    run: Option<LiveRun>,
    limited: bool,
}

#[derive(Deserialize)]
struct ChatFrame {
    #[serde(skip)]
    answer: Option<Box<PresentedAnswer>>,
    topic: String,
    data: FrameData,
}

impl ChatFrame {
    fn is_terminal(&self) -> bool {
        // A final, non-intermediate chunk is the last frame on graceful
        // hook stops, which bypass the normal event drain.
        match self.topic.as_str() {
            "stream.response_chunk" => self.data.is_final && !self.data.is_intermediate,
            "stream.run_complete" | "stream.run_error" => true,
            _ => false,
        }
    }
}

#[derive(Deserialize)]
struct FrameData {
    run_id: String,
    session_key: Option<String>,
    seq: Option<u64>,
    delta: Option<Value>,
    content: Option<String>,
    tool_call_id: Option<String>,
    change: Option<ChatToolChange>,
    error: Option<String>,
    error_code: Option<String>,
    #[serde(flatten)]
    receipt: aleph_protocol::receipt::ReceiptDisplay,
    joined_run_id: Option<String>,
    event: Option<AgentTraceEvent>,
    summary: Option<Value>,
    plan_stamp: Option<Value>,
    #[serde(skip)]
    plan_update: Option<(u64, PlanSnapshot)>,
    #[serde(default)]
    is_final: bool,
    #[serde(default)]
    is_intermediate: bool,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Row {
    Answer {
        key: String,
        answer: Box<PresentedAnswer>,
        #[serde(skip_serializing_if = "Option::is_none")]
        source_seq: Option<String>,
    },
    Text {
        key: String,
        role: String,
        text: String,
        streaming: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        workspace_feedback: Option<feedback::Counts>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        evidence: Vec<evidence::Reference>,
        #[serde(skip_serializing_if = "Option::is_none")]
        assistant_run_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        settled_run_id: Option<String>,
    },
    Tool {
        key: String,
        run_id: String,
        tool_call_id: String,
        display_name: String,
        args_text: String,
        status: &'static str,
        duration_ms: Option<u64>,
        has_diff: bool,
        groupable: bool,
        presentation_omitted: bool,
    },
}

impl Row {
    fn group_entry(&self) -> GroupEntry {
        let run = match self {
            Self::Tool {
                run_id,
                groupable: true,
                ..
            } if !run_id.is_empty() => Some(run_id.clone()),
            _ => None,
        };
        GroupEntry {
            key: self.key().to_owned(),
            run,
        }
    }

    fn key(&self) -> &str {
        match self {
            Self::Answer { key, .. } | Self::Text { key, .. } | Self::Tool { key, .. } => key,
        }
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Patch {
    upsert: Vec<Row>,
    remove: Vec<String>,
    append_order: Vec<String>,
    #[serde(flatten)]
    groups: GroupChanges,
    #[serde(skip_serializing_if = "Option::is_none")]
    insert_after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    insert_before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_answer_history: Option<bool>,
    reconcile: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    terminal_run: Option<String>,
    active_run: Option<String>,
    missing_prefix: bool,
    unconfirmed: bool,
    dropped_unconfirmed: bool,
    can_resume: bool,
    #[serde(flatten)]
    plan: Option<Value>,
    #[serde(skip)]
    plan_input: Option<PlanInput>,
    error: Option<String>,
    #[serde(rename = "error_code", skip_serializing_if = "Option::is_none")]
    error_code: Option<String>,
    #[serde(flatten)]
    receipt: aleph_protocol::receipt::ReceiptDisplay,
}

impl Patch {
    fn insert(&mut self, row: Row) {
        self.append_order.push(row.key().to_owned());
        self.upsert.push(row);
    }

    fn update(&mut self, row: Row) {
        if let Some(previous) = self
            .upsert
            .iter_mut()
            .find(|prior| prior.key() == row.key())
        {
            *previous = row;
        } else {
            self.upsert.push(row);
        }
    }
}

impl ChatState {
    pub fn reset(&mut self, session: String) {
        let generation = self.plan_generation;
        *self = Self {
            session,
            plan_generation: generation,
            ..Self::default()
        };
        self.plan.reset(self.session.clone(), self.plan_generation);
    }

    pub fn accept_plan_event(&mut self, generation: u64, event: Value) -> Value {
        let data = &event["data"];
        let request = event["request"].as_u64().unwrap_or_default();
        let input = match event["kind"].as_str() {
            Some("bind")
                if event["session_key"] == self.session && generation >= self.plan_generation =>
            {
                self.plan_generation = generation;
                self.plan.reset(self.session.clone(), generation);
                if let Some(run) = &self.live {
                    self.plan
                        .apply(generation, PlanInput::RunStarted(run.id.clone()));
                }
                if event["live"] == true {
                    PlanInput::Subscribed
                } else {
                    PlanInput::SubscriptionFailed
                }
            }
            _ if generation != self.plan_generation => return Value::Null,
            Some("history") => {
                let stamp = serde_json::from_value(data["plan_stamp"].clone());
                let plan = data
                    .get("plan")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose();
                match (stamp, plan) {
                    (Ok(plan_stamp), Ok(plan)) if data["session_key"] == self.session => {
                        PlanInput::History {
                            request,
                            session_key: self.session.clone(),
                            plan_stamp,
                            plan,
                        }
                    }
                    _ => PlanInput::Failed { request },
                }
            }
            Some("change") if data["session_key"] == self.session => {
                serde_json::from_value(data.clone()).map_or(PlanInput::Lost, PlanInput::Change)
            }
            Some("lost") => PlanInput::Lost,
            Some("read") => PlanInput::Read,
            Some("failed") => PlanInput::Failed { request },
            Some("disconnected") => PlanInput::Disconnected,
            Some("deleted") => PlanInput::Deleted,
            _ => return Value::Null,
        };
        self.apply_plan(input).unwrap_or(Value::Null)
    }

    fn apply_plan(&mut self, input: PlanInput) -> Option<Value> {
        match self.plan.apply(self.plan_generation, input) {
            PlanEffect::Ignore => None,
            PlanEffect::Resync => Some(json!({"planRequest":self.plan.pending_request()})),
            effect @ (PlanEffect::Render | PlanEffect::Retry) => {
                let rows = self.plan.rows();
                let retry = effect == PlanEffect::Retry
                    || self.plan.snapshot().is_some() && self.plan.needs_retry();
                Some(json!({
                    "plan": self.plan.snapshot(), "planIndices": rows.visible(true),
                    "planActive": rows.visible(false).first(), "planTotal": rows.total(),
                    "planCompleted": rows.done_count(), "planRetry": retry,
                }))
            }
        }
    }

    pub fn begin_child_snapshot(&mut self) -> u32 {
        self.activity.begin_snapshot()
    }

    pub fn merge_child_snapshot(&mut self, request: u32, result: Value) -> Value {
        self.activity
            .merge_response(&self.session, request, result)
            .map_or(
                Value::Null,
                |refresh| json!({"nodes": self.activity.nodes(), "refresh": refresh}),
            )
    }

    pub fn accept_child_event(&mut self, event: Value) -> Value {
        let Ok(event) = serde_json::from_value(event) else {
            return Value::Null;
        };
        self.activity.accept(&self.session, event).map_or(
            Value::Null,
            |refresh| json!({"nodes": self.activity.nodes(), "refresh": refresh}),
        )
    }

    pub fn begin_send(&mut self, text: String, now_ms: u64) -> Value {
        let mut patch = self.patch();
        if self.live.is_some() || self.pending.is_some() {
            return encode(patch);
        }
        self.close_sealed_answers(&mut patch);
        self.generation += 1;
        let pending = PendingSend {
            prompt: Prompt {
                key: format!("local/{}", self.generation),
                text,
            },
            started_ms: now_ms,
            held: Vec::new(),
            bytes: 0,
            incomplete: false,
            handoffs: Vec::new(),
        };
        patch.insert(pending.prompt.row());
        self.pending = Some(pending);
        self.encode_patch(patch)
    }

    pub fn resolve_send(&mut self, session: String, run: Option<String>, now_ms: u64) -> Value {
        let mut patch = self.patch();
        let Some(mut pending) = self.pending.take() else {
            return encode(patch);
        };
        let Some(run_id) = run else {
            patch.remove.push(pending.prompt.key);
            return self.encode_patch(patch);
        };
        if session != self.session {
            self.revoke_evidence(&mut patch);
            self.evidence = Default::default();
            self.answer_scope = AnswerScope::Unknown;
            self.plan.reset(session.clone(), self.plan_generation);
            self.session = session;
        }
        self.intermediate_run = None;
        self.apply_plan(PlanInput::RunStarted(run_id.clone()));
        let held = std::mem::take(&mut pending.held);
        let expired = now_ms.saturating_sub(pending.started_ms) > EARLY_AGE_MS;
        let missing = pending.incomplete || expired;
        let mut run = LiveRun::new(run_id.clone(), now_ms, missing);
        run.prompt = Some(pending.prompt);
        self.live = Some(run);
        let (own, others): (Vec<_>, Vec<_>) = held
            .into_iter()
            .partition(|frame| frame.data.run_id == run_id);
        if !expired {
            for frame in own {
                self.fold_live_frame(frame, now_ms, &mut patch);
            }
        }
        let handoff = pending
            .handoffs
            .into_iter()
            .find(|frame| frame.data.run_id == run_id);
        if let Some(frame) = handoff {
            self.fold_live_frame(frame, now_ms, &mut patch);
            // The send now follows the run it joined; that run's frames held
            // alongside it belong to this conversation too.
            let joined = self.live.as_ref().map(|run| run.id.clone());
            if let (false, Some(joined)) = (expired, joined) {
                for frame in others
                    .into_iter()
                    .filter(|frame| frame.data.run_id == joined)
                {
                    self.fold_live_frame(frame, now_ms, &mut patch);
                }
            }
        }
        patch.reconcile |= missing;
        self.finish_patch(&mut patch);
        self.encode_patch(patch)
    }

    pub fn accept(&mut self, event: Value) -> Value {
        let mut patch = self.patch();
        let Some(topic) = event.get("topic").and_then(Value::as_str) else {
            return encode(patch);
        };
        if !matches!(
            topic,
            CHAT_ANSWER_TOPIC
                | "stream.run_accepted"
                | "stream.response_chunk"
                | "stream.chat_tool"
                | "stream.run_complete"
                | "stream.run_error"
                | "stream.run_joined"
                | "stream.agent_trace"
        ) || (topic == "stream.agent_trace"
            && event["data"]["event"]["call"]["tool_name"] != "scratchpad")
        {
            return encode(patch);
        }
        let now_ms = event.get("nowMs").and_then(Value::as_u64).unwrap_or(0);
        let bytes = if self.pending.is_some() {
            serde_json::to_vec(&event).map_or(usize::MAX, |value| value.len())
        } else {
            0
        };
        let answer = if topic == CHAT_ANSWER_TOPIC {
            let Ok(StreamEvent::ChatAnswer {
                session_key,
                answer,
            }) = StreamEvent::deserialize(&event["data"])
            else {
                return encode(patch);
            };
            if !answer.is_valid_for(&session_key) {
                return encode(patch);
            }
            Some(answer)
        } else {
            None
        };
        let Ok(mut frame) = serde_json::from_value::<ChatFrame>(event) else {
            return encode(patch);
        };
        frame.answer = answer;
        if frame.topic == "stream.run_accepted" {
            if self.pending.is_none()
                && frame.data.session_key.as_deref() == Some(self.session.as_str())
                && self
                    .live
                    .as_ref()
                    .is_none_or(|run| run.id != frame.data.run_id)
                && self.last_ended.as_ref() != Some(&frame.data.run_id)
                && !self.committed.iter().any(|message| {
                    message.run_id.as_ref() == Some(&frame.data.run_id)
                        && message.role == "assistant"
                        && (self.intermediate_run.as_ref().map(|run| &run.id)
                            != Some(&frame.data.run_id)
                            || message
                                .stamped_answer(&self.session, self.answer_scope.instance())
                                .is_some())
                })
                && !self.sealed.iter().any(|run| run.id == frame.data.run_id)
            {
                // Core has admitted a successor. Preserve any predecessor rows
                // that still await history, including after a missed terminal.
                self.close_sealed_answers(&mut patch);
                self.retain_live_preview(&mut patch, true);
                self.apply_plan(PlanInput::RunStarted(frame.data.run_id.clone()));
                let mut run = LiveRun::new(frame.data.run_id, now_ms, false);
                if let Some(confirmed) = self
                    .intermediate_run
                    .take()
                    .filter(|prior| prior.id == run.id)
                {
                    match confirmed.sources {
                        Some(sources) => run.intermediate_sources = sources,
                        None => run.answer = LiveAnswer::Unconfirmed,
                    }
                }
                self.live = Some(run);
            }
            self.finish_patch(&mut patch);
            return self.encode_patch(patch);
        }
        if frame.topic == "stream.agent_trace" {
            let Some(AgentTraceEvent::ToolCallCompleted {
                call,
                result: AgentTraceToolResult::Success { output },
                ..
            }) = frame.data.event.take()
            else {
                return encode(patch);
            };
            let (Some(seq), Ok(Some(plan))) = (
                call.scratchpad_completion_seq,
                snapshot_from_tool_output(&output),
            ) else {
                return encode(patch);
            };
            frame.data.plan_update = Some((seq, plan));
        }
        if self.intermediate_run.as_ref().map(|run| &run.id) == Some(&frame.data.run_id)
            && frame.is_terminal()
        {
            self.last_ended = self.intermediate_run.take().map(|run| run.id);
        }
        let detached_plan_owner = self.live.is_none()
            && self
                .sealed
                .back()
                .is_some_and(|run| run.id == frame.data.run_id);
        if self
            .live
            .as_ref()
            .is_some_and(|run| run.id == frame.data.run_id)
        {
            self.fold_live_frame(frame, now_ms, &mut patch);
        } else if let Some(run) = self
            .sealed
            .iter_mut()
            .find(|run| run.detached && run.id == frame.data.run_id)
        {
            if frame.answer.is_some() {
                return encode(patch);
            }
            let anchor = run.last_row_key().map(str::to_owned);
            if Self::fold_frame(run, frame, now_ms, &mut patch) {
                run.detached = false;
            }
            if !detached_plan_owner {
                patch.plan_input = None;
            }
            if !patch.append_order.is_empty() {
                patch.insert_after = anchor.or_else(|| Some(run.preview_key()));
            }
        } else if let Some(pending) = &mut self.pending {
            // Keep complete frames only and never retain unrelated data after the send reply.
            if frame.topic == "stream.run_joined" {
                if pending.handoffs.len() < EARLY_FRAMES {
                    pending.handoffs.push(frame);
                } else {
                    pending.incomplete = true;
                }
            } else if now_ms.saturating_sub(pending.started_ms) > EARLY_AGE_MS {
                pending.held.clear();
                pending.bytes = 0;
                pending.incomplete = true;
            } else if pending.held.len() < EARLY_FRAMES
                && pending.bytes.saturating_add(bytes) <= EARLY_BYTES
            {
                pending.bytes += bytes;
                pending.held.push(frame);
            } else {
                pending.incomplete = true;
            }
        }
        self.record_plan(&mut patch);
        self.finish_patch(&mut patch);
        self.encode_patch(patch)
    }

    fn record_plan(&mut self, patch: &mut Patch) {
        if let Some(update) = patch
            .plan_input
            .take()
            .and_then(|input| self.apply_plan(input))
        {
            patch.plan = Some(update);
        }
    }

    fn close_sealed_answers(&mut self, patch: &mut Patch) {
        for run in &mut self.sealed {
            run.answer.close(patch);
        }
    }

    pub fn discard_sealed_answers(&mut self) -> Value {
        let mut patch = self.patch();
        self.close_sealed_answers(&mut patch);
        self.encode_patch(patch)
    }

    fn revoke_evidence(&mut self, patch: &mut Patch) {
        let updated: HashSet<_> = patch
            .upsert
            .iter()
            .map(|row| row.key().to_owned())
            .collect();
        for (index, key, settled) in self.evidence.visible.drain(..) {
            let message = &self.committed[index];
            if !updated.contains(&key) {
                patch
                    .upsert
                    .push(message.text_row(key, settled, Vec::new(), None));
            }
        }
        self.evidence.suspend();
    }

    pub fn interrupt(&mut self) -> Value {
        let mut patch = Patch::default();
        self.intermediate_run = None;
        self.answer_scope = AnswerScope::Unavailable;
        for run in self.live.iter_mut().chain(&mut self.sealed) {
            run.answer.close(&mut patch);
        }
        let mut occurrences = HashMap::new();
        for message in &mut self.committed {
            if message.role == "user" {
                let key = message.history_key(self.scrollback.is_some(), &mut occurrences);
                if message.workspace_feedback.take().is_some() {
                    patch
                        .upsert
                        .push(message.text_row(key, false, Vec::new(), None));
                }
            }
            if let Some(answer) = message.answer.take() {
                let key = answers::key(&answer);
                if self.groups.position(&key).is_some() {
                    patch.remove.push(key);
                }
            }
        }
        self.revoke_evidence(&mut patch);
        if let Some(run) = &mut self.live {
            run.missing_prefix = true;
            run.can_resume = false;
        }
        if let Some(pending) = &mut self.pending {
            pending.held.clear();
            pending.bytes = 0;
            pending.incomplete = true;
        }
        self.finish_patch(&mut patch);
        self.encode_patch(patch)
    }

    /// Allow composing without losing the interrupted run's live subscription.
    pub fn resume_composing(&mut self) -> Value {
        let mut patch = self.patch();
        if self.live.as_ref().is_some_and(|run| run.can_resume) {
            self.retain_live_preview(&mut patch, true);
            self.finish_patch(&mut patch);
        }
        self.encode_patch(patch)
    }

    /// Keep observation watermarks, but require fresh evidence for the new grant.
    pub fn bind_review_grant(&mut self, grant: String) {
        if self.review_grant != grant {
            self.evidence.suspend();
            for message in &mut self.committed {
                message.evidence_suspended = true;
            }
            self.review_grant = grant;
        }
    }

    /// Reuse selection notes only for sources whose grant is unchanged.
    pub fn bind_feedback_grant(&mut self, grant: String) {
        if self.feedback_grant != grant {
            feedback::retain_authorized(&mut self.committed, &self.feedback_grant, &grant);
            self.feedback_grant = grant;
        }
    }

    pub fn replace_history(&mut self, history: Value, details: Value) -> Value {
        let Ok(mut history) = serde_json::from_value::<History>(history) else {
            return Value::Null;
        };
        if self.session != history.session_key
            || history.scrollback.as_ref().is_some_and(|page| {
                page.requested_before.is_some()
                    || page.status == ScrollbackStatus::StaleBoundary
                    || !valid_page(page, &history.messages)
            })
        {
            return Value::Null;
        }
        let assistant_runs: HashSet<_> = history
            .messages
            .iter()
            .filter(|message| message.role == "assistant")
            .filter_map(|message| message.run_id.as_deref())
            .collect();
        let request_answer_history = self.bind_answer_history(&history, &assistant_runs);
        let mut confirmed = Vec::new();
        for run in std::mem::take(&mut self.sealed) {
            if assistant_runs.contains(run.id.as_str())
                && !(run.detached
                    && (history.live_status_stale
                        || history.active_run.as_deref() == Some(&run.id)))
            {
                confirmed.push(run);
            } else {
                self.sealed.push_back(run);
            }
        }
        // Send acknowledgement can precede execution registration. A missing
        // active slot alone is not evidence that the run ended.
        if let Some(mut run) = self.live.take_if(|run| {
            assistant_runs.contains(run.id.as_str())
                && ((!history.live_status_stale && history.active_run.as_deref() != Some(&run.id))
                    || history.messages.iter().any(|message| {
                        message.run_id.as_ref() == Some(&run.id)
                            && message
                                .stamped_answer(&self.session, self.answer_scope.instance())
                                .is_some()
                    }))
        }) {
            self.last_ended = Some(run.id.clone());
            run.fold.seal_chat_run(&run.id, 0);
            confirmed.push(run);
        }
        if !history.live_status_stale && self.live.is_none() && self.pending.is_none() {
            if let Some(id) = &history.active_run {
                match self.sealed.iter().position(|run| &run.id == id) {
                    Some(index) if self.sealed[index].detached => {
                        self.live = self.sealed.remove(index);
                        if let Some(run) = &mut self.live {
                            run.detached = false;
                        }
                    }
                    None if Some(id) != self.last_ended.as_ref() => {
                        if assistant_runs.contains(id.as_str()) {
                            // Intermediate text needs an explicit admission before streaming resumes.
                            self.intermediate_run = Some(IntermediateRun {
                                id: id.clone(),
                                sources: Some(history.intermediate_sources(id)),
                            });
                        } else {
                            self.live = Some(LiveRun::new(id.clone(), 0, true));
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(run) = &mut self.live {
            self.plan
                .apply(self.plan_generation, PlanInput::RunStarted(run.id.clone()));
            run.can_resume =
                !history.live_status_stale && run.missing_prefix && history.active_run.is_none();
        }
        let user_runs: HashSet<_> = history
            .messages
            .iter()
            .filter(|message| message.role == "user")
            .filter_map(|message| message.run_id.as_deref())
            .collect();
        for run in self.live.iter_mut().chain(&mut self.sealed) {
            if user_runs.contains(run.id.as_str()) {
                run.prompt = None;
            }
        }

        let requested_runs = if details.is_null() {
            Vec::new()
        } else {
            history
                .messages
                .iter()
                .filter_map(|message| message.run_id.clone())
                .collect()
        };
        self.evidence.observe(
            history
                .canonical_session_key
                .as_deref()
                .unwrap_or(&self.session),
            self.answer_scope.instance(),
            &mut history.messages,
        );
        self.merge_tail(history.messages, history.scrollback);
        // Keep already observed live tool keys during the transition to the
        // scoped replay response, so a focused reader is not briefly removed.
        for run in confirmed {
            if run.rows().any(|row| matches!(row, Row::Tool { .. })) {
                self.replay.insert(
                    run.id.clone(),
                    ReplayDetail {
                        run: Some(run),
                        limited: false,
                    },
                );
            }
        }
        if !requested_runs.is_empty() {
            self.store_details(requested_runs, details);
        }
        let mut snapshot = self.snapshot();
        if request_answer_history && self.live.is_some() {
            snapshot["requestAnswerHistory"] = json!(true);
        }
        snapshot
    }

    fn merge_tail(&mut self, messages: Vec<Message>, page: Option<ScrollbackPage>) {
        let overlap = if self.scrollback.is_some() && page.is_some() && !self.needs_latest {
            messages.first().and_then(|first| {
                self.committed
                    .iter()
                    .position(|message| message.message_id == first.message_id)
            })
        } else {
            None
        };
        let prefix = overlap.filter(|&index| {
            let tail_ids: HashSet<_> = messages
                .iter()
                .filter_map(|message| message.message_id.as_deref())
                .collect();
            self.committed[..index].iter().all(|message| {
                message
                    .message_id
                    .as_deref()
                    .is_some_and(|id| !tail_ids.contains(id))
            })
        });
        self.scrollback_reset = self.needs_latest
            || (self.scrollback.is_some() && !self.committed.is_empty() && prefix.is_none());
        self.needs_latest = false;
        if let Some(index) = prefix.filter(|&index| index > 0) {
            self.committed.truncate(index);
            self.committed.extend(messages);
        } else {
            if self.scrollback_reset {
                self.replay.clear();
            }
            self.committed = messages;
            self.scrollback = page;
        }
        let runs: HashSet<_> = self
            .committed
            .iter()
            .filter_map(|message| message.run_id.as_deref())
            .collect();
        self.replay.retain(|id, _| runs.contains(id.as_str()));
    }

    pub fn prepend_history(&mut self, history: Value, requested_before: String) -> Value {
        let Ok(mut history) = serde_json::from_value::<History>(history) else {
            return Value::Null;
        };
        let Some(page) = history.scrollback.take() else {
            return Value::Null;
        };
        if self.session != history.session_key
            || history.session_instance.as_deref() != self.answer_scope.instance()
            || self.needs_latest
            || self
                .scrollback
                .as_ref()
                .and_then(|page| page.next_before.as_deref())
                != Some(&requested_before)
            || page.requested_before.as_deref() != Some(&requested_before)
            || !valid_page(&page, &history.messages)
        {
            return Value::Null;
        }
        if page.status == ScrollbackStatus::StaleBoundary {
            self.needs_latest = true;
            self.scrollback_reset = true;
            return self.snapshot();
        }
        // Raced reads may repeat the committed prefix at the end of the page.
        // Reject an overlap elsewhere rather than rearranging canonical rows.
        let committed_ids: HashSet<_> = self
            .committed
            .iter()
            .filter_map(|message| message.message_id.as_deref())
            .collect();
        let overlap = history.messages.iter().position(|message| {
            message
                .message_id
                .as_deref()
                .is_some_and(|id| committed_ids.contains(id))
        });
        if let Some(index) = overlap {
            let duplicate = &history.messages[index..];
            if duplicate.len() > self.committed.len()
                || duplicate
                    .iter()
                    .zip(&self.committed)
                    .any(|(older, current)| older.message_id != current.message_id)
                || (index == 0 && page.next_before.is_some())
            {
                return Value::Null;
            }
        }
        self.evidence.observe(
            history
                .canonical_session_key
                .as_deref()
                .unwrap_or(&self.session),
            self.answer_scope.instance(),
            &mut history.messages,
        );
        if let Some(index) = overlap {
            for (incoming, cached) in history.messages[index..]
                .iter_mut()
                .zip(&mut self.committed)
            {
                self.evidence.restore_overlap(incoming, cached);
                // An authorized reread may restore a revoked note on the same user message.
                if cached.workspace_feedback.is_none()
                    && cached.role == "user"
                    && incoming.role == cached.role
                    && incoming.content == cached.content
                    && incoming.run_id == cached.run_id
                {
                    cached.workspace_feedback = incoming.workspace_feedback.take();
                }
            }
            history.messages.truncate(index);
        }
        history.messages.append(&mut self.committed);
        self.committed = history.messages;
        self.scrollback = Some(page);
        self.scrollback_reset = false;
        self.snapshot()
    }

    pub fn apply_history_details(&mut self, run_ids: Vec<String>, details: Value) -> Value {
        self.store_details(run_ids, details);
        self.snapshot()
    }

    fn store_details(&mut self, run_ids: Vec<String>, details: Value) {
        let represented: HashSet<_> = self
            .committed
            .iter()
            .filter_map(|message| message.run_id.as_deref())
            .collect();
        let details = serde_json::from_value::<ChatTranscriptDetails>(details).ok();
        let mut groups = HashMap::new();
        let batch_limited = details.is_none_or(|details| {
            groups.extend(
                details
                    .runs
                    .into_iter()
                    .map(|group| (group.run_id.clone(), group)),
            );
            details.limited
        });
        let mut seen = HashSet::new();
        for id in run_ids {
            if !represented.contains(id.as_str()) || !seen.insert(id.clone()) {
                continue;
            }
            let detail = if let Some(group) = groups.remove(&id) {
                let mut run = LiveRun::new(id.clone(), 0, false);
                for delta in group.tools {
                    run.fold_tool(&delta, 0);
                }
                run.fold.seal_chat_run(&id, 0);
                ReplayDetail {
                    run: Some(run),
                    limited: group.limited || batch_limited,
                }
            } else {
                ReplayDetail {
                    run: None,
                    limited: true,
                }
            };
            self.replay.insert(id, detail);
        }
    }

    fn snapshot(&mut self) -> Value {
        let provisional: HashSet<_> = self
            .live
            .iter()
            .chain(&self.sealed)
            .map(|run| run.id.as_str())
            .collect();
        let mut last_stamped_message = HashMap::new();
        let mut first_assistant = HashMap::new();
        let mut last_assistant = HashMap::new();
        for (index, message) in self.committed.iter().enumerate() {
            if let Some(run) = message
                .run_id
                .as_deref()
                .filter(|_| matches!(message.role.as_str(), "user" | "assistant"))
            {
                last_stamped_message.insert(run, index);
                if message.role == "assistant" {
                    last_assistant.insert(run, index);
                    first_assistant.entry(run).or_insert(index);
                }
            }
        }
        self.evidence.visible.clear();
        let mut evidence = self.evidence.rows(&self.committed);
        self.committed_diffs.clear();
        let mut rows = Vec::new();
        let mut occurrences = HashMap::<String, usize>::new();
        for (index, message) in self.committed.iter().enumerate() {
            // Only the dedicated replay projection may render stored tool data.
            if !matches!(message.role.as_str(), "user" | "assistant") {
                continue;
            }
            let run = message.run_id.as_deref().unwrap_or("");
            let group = first_assistant
                .get(run)
                .or_else(|| last_stamped_message.get(run))
                .copied()
                == Some(index);
            let replay = (group && !provisional.contains(run))
                .then(|| self.replay.get(run).and_then(|detail| detail.run.as_ref()))
                .flatten();
            if message.role == "assistant" {
                append_replay(replay, &mut rows, &mut self.committed_diffs);
            }
            let key = message.history_key(self.scrollback.is_some(), &mut occurrences);
            if last_assistant.get(run) == Some(&index) && !provisional.contains(run) {
                if let Some(row) = message.answer_row(&self.session, self.answer_scope.instance()) {
                    rows.push(row);
                }
            }
            let references = evidence.remove(&index).unwrap_or_default();
            let settled = group && !provisional.contains(run);
            if !references.is_empty() {
                self.evidence.visible.push((index, key.clone(), settled));
            }
            rows.push(message.text_row(
                key,
                settled,
                references,
                message.feedback(&self.session, self.answer_scope.instance()),
            ));
            if message.role != "assistant" {
                append_replay(replay, &mut rows, &mut self.committed_diffs);
            }
        }
        for run in &self.sealed {
            rows.push(run.preview_label());
            rows.extend(run.rows());
        }
        if let Some(pending) = &self.pending {
            rows.push(pending.prompt.row());
        }
        if let Some(run) = &self.live {
            rows.extend(run.rows());
        }
        self.groups
            .rebuild(rows.iter().map(Row::group_entry).collect());
        let (visible_order, groups) = self.groups.layout();
        json!({"rows": rows, "visibleOrder": visible_order, "groups": groups, "activeRun": self.live.as_ref().map(|run| &run.id), "plan": self.plan.snapshot(),
            "missingPrefix": self.has_missing_prefix(), "unconfirmed": !self.sealed.is_empty(),
            "unconfirmedRuns": self.sealed.iter().map(|run| &run.id).collect::<Vec<_>>(),
            "droppedUnconfirmed": self.dropped_unconfirmed,
            "limited": self.replay.iter().any(|(id, detail)| detail.limited && !provisional.contains(id.as_str())),
            "canResume": self.live.as_ref().is_some_and(|run| run.can_resume),
            "scrollbackSupported": self.scrollback.is_some(),
            "nextBefore": self.scrollback.as_ref().filter(|_| !self.needs_latest).and_then(|page| page.next_before.as_deref()),
            "scrollbackReset": self.scrollback_reset,
            "needsLatest": self.needs_latest,
            "continuationUnavailable": self.scrollback.as_ref().is_some_and(|page| page.status == ScrollbackStatus::ContinuationUnavailable)})
    }

    pub fn diff_body(&self, key: &str) -> Option<&[aleph_protocol::FileChange]> {
        let body = self
            .live
            .iter()
            .chain(self.sealed.iter())
            .find_map(|run| {
                run.fold.iter().find_map(|entry| match entry {
                    TranscriptEntry::Tool(row) if row.id == key => Some(&row.body),
                    _ => None,
                })
            })
            .or_else(|| self.committed_diffs.get(key));
        match body {
            Some(RowBody::FileChanges(changes)) => Some(changes),
            _ => None,
        }
    }

    fn encode_patch(&mut self, mut patch: Patch) -> Value {
        for key in &patch.remove {
            if let Some(index) = self.groups.position(key) {
                self.groups.replace(index..index + 1, [], &mut patch.groups);
            }
        }
        let appended: HashSet<_> = patch.append_order.iter().map(String::as_str).collect();
        let mut entries = HashMap::new();
        for row in &patch.upsert {
            let entry = row.group_entry();
            if appended.contains(row.key()) && self.groups.position(row.key()).is_none() {
                entries.insert(row.key(), entry);
            } else {
                self.groups.update(entry, &mut patch.groups);
            }
        }
        if !entries.is_empty() {
            let at = patch
                .insert_before
                .as_deref()
                .and_then(|key| self.groups.position(key))
                .or_else(|| {
                    patch
                        .insert_after
                        .as_deref()
                        .and_then(|key| self.groups.position(key))
                        .map(|index| index + 1)
                })
                .unwrap_or_else(|| self.groups.len());
            let inserted = patch
                .append_order
                .iter()
                .filter_map(|key| entries.remove(key.as_str()));
            self.groups.replace(at..at, inserted, &mut patch.groups);
        }
        encode(patch)
    }

    fn patch(&self) -> Patch {
        let mut patch = Patch::default();
        self.finish_patch(&mut patch);
        patch
    }

    fn finish_patch(&self, patch: &mut Patch) {
        patch.active_run = self.live.as_ref().map(|run| run.id.clone());
        patch.missing_prefix = self.has_missing_prefix();
        patch.unconfirmed = !self.sealed.is_empty();
        patch.dropped_unconfirmed = self.dropped_unconfirmed;
        patch.can_resume = self.live.as_ref().is_some_and(|run| run.can_resume);
    }

    fn has_missing_prefix(&self) -> bool {
        self.live
            .iter()
            .chain(&self.sealed)
            .any(|run| run.missing_prefix)
    }

    fn fold_live_frame(&mut self, frame: ChatFrame, now_ms: u64, patch: &mut Patch) {
        if let Some(answer) = frame.answer {
            if let Some(run) = self.live.as_mut().filter(|run| {
                run.id == answer.run_id && frame.data.session_key.as_ref() == Some(&self.session)
            }) {
                run.accept_answer(&self.answer_scope, answer, patch);
            }
            return;
        }
        if frame.topic == "stream.run_joined" {
            self.follow_joined_run(frame.data.joined_run_id, now_ms, patch);
            return;
        }
        if let Some(run) = &mut self.live {
            if Self::fold_frame(run, frame, now_ms, patch) {
                self.retain_live_preview(patch, false);
            }
            self.record_plan(patch);
        }
    }

    fn fold_frame(run: &mut LiveRun, frame: ChatFrame, now_ms: u64, patch: &mut Patch) -> bool {
        let terminal = frame.is_terminal();
        let data = frame.data;
        if data
            .seq
            .is_some_and(|seq| run.last_seq.is_some_and(|last| last >= seq))
        {
            return false;
        }
        if data.seq.is_some() {
            run.last_seq = data.seq;
        }
        run.can_resume = false;
        let changes = match frame.topic.as_str() {
            "stream.response_chunk" => {
                let text = data
                    .content
                    .or_else(|| {
                        data.delta
                            .and_then(|delta| delta.as_str().map(str::to_owned))
                    })
                    .unwrap_or_default();
                run.fold.apply_live(
                    &StreamEvent::ResponseChunk {
                        run_id: run.id.clone(),
                        seq: data.seq.unwrap_or(0),
                        content: text,
                        chunk_index: 0,
                        is_final: false,
                        is_intermediate: false,
                    },
                    now_ms,
                )
            }
            "stream.chat_tool" => data.tool_call_id.zip(data.change).map_or_else(
                Vec::new,
                |(tool_call_id, change)| {
                    run.fold_tool(
                        &ChatToolDelta {
                            tool_call_id,
                            change,
                        },
                        now_ms,
                    )
                },
            ),
            "stream.agent_trace" => {
                if let Some((seq, plan)) = data.plan_update {
                    patch.plan_input = Some(PlanInput::Legacy {
                        run_id: run.id.clone(),
                        completion_seq: Some(seq),
                        plan,
                    });
                }
                Vec::new()
            }
            "stream.run_error" => {
                patch.error_code = data.error_code;
                patch.receipt = data.receipt;
                patch.error = Some(data.error.unwrap_or_else(|| "unknown error".into()));
                Vec::new()
            }
            _ => Vec::new(),
        };
        run.project_changes(changes, data.seq, patch);
        if terminal {
            let summary = data.summary.unwrap_or_default();
            if frame.topic == "stream.run_error"
                || summary["terminate_reason"]
                    .as_str()
                    .is_some_and(|reason| reason != "completed")
                || !matches!(&run.answer, LiveAnswer::Visible { answer, .. } if answer.block.complete)
            {
                run.answer.close(patch);
                patch.request_answer_history = None;
            }
            run.can_bridge_commit = frame.topic == "stream.run_complete"
                && matches!(run.answer, LiveAnswer::Visible { .. });
            let stamp = data.plan_stamp.as_ref().unwrap_or(&summary["plan_stamp"]);
            patch.plan_input = Some(PlanInput::Terminal {
                run_id: run.id.clone(),
                plan_stamp: serde_json::from_value(stamp.clone()).ok(),
                plan: serde_json::from_value(summary["plan"].clone()).ok(),
            });
            let changes = run.fold.seal_chat_run(&run.id, now_ms);
            run.project_changes(changes, data.seq, patch);
            patch.reconcile = true;
            patch.terminal_run = Some(run.id.clone());
        }
        terminal
    }

    /// Core folded this send into the run already live on the session, so
    /// the send's own id will never produce a reply. Its prompt row goes —
    /// the folded message is committed inside the live run's turn and the
    /// reload brings it back there. The joined run becomes the live run at
    /// once, so Stop tracks the run that is actually answering and that run's
    /// frames, its terminal one included, land while the reload is in flight.
    /// Its earlier frames were not seen here, so it starts with a missing
    /// prefix the reload fills in.
    fn follow_joined_run(&mut self, joined: Option<String>, now_ms: u64, patch: &mut Patch) {
        let Some(mut run) = self.live.take() else {
            return;
        };
        run.answer.close(patch);
        patch.request_answer_history = None;
        patch
            .remove
            .extend(run.rows().map(|row| row.key().to_owned()));
        self.last_ended = Some(run.id);
        patch.reconcile = true;
        let Some(joined) = joined else {
            return;
        };
        // A run already sealed here has ended or is shown as its own preview.
        if self.sealed.iter().any(|sealed| sealed.id == joined) {
            return;
        }
        self.apply_plan(PlanInput::RunStarted(joined.clone()));
        self.live = Some(LiveRun::new(joined, now_ms, true));
    }

    fn retain_live_preview(&mut self, patch: &mut Patch, detached: bool) {
        let Some(mut run) = self.live.take() else {
            return;
        };
        if detached {
            run.answer.close(patch);
        }
        run.detached = detached;
        run.can_resume = false;
        if detached {
            patch.insert_before = run.rows().next().map(|first| first.key().to_owned());
            patch.insert(run.preview_label());
        } else {
            self.last_ended = Some(run.id.clone());
        }
        if self.sealed.len() == UNCONFIRMED_RUN_LIMIT {
            if let Some(previous) = self.sealed.pop_front() {
                self.dropped_unconfirmed = true;
                patch.remove.push(previous.preview_key());
                patch
                    .remove
                    .extend(previous.rows().map(|row| row.key().to_owned()));
            }
        }
        self.sealed.push_back(run);
    }
}

impl Prompt {
    fn row(&self) -> Row {
        Row::Text {
            key: self.key.clone(),
            role: "user".into(),
            text: self.text.clone(),
            streaming: false,
            workspace_feedback: None,
            evidence: Vec::new(),
            assistant_run_id: None,
            settled_run_id: None,
        }
    }
}

impl LiveRun {
    fn new(id: String, now_ms: u64, missing_prefix: bool) -> Self {
        let mut fold = Transcript::new();
        fold.adopt_live_run(&id, now_ms);
        Self {
            id,
            fold,
            answer: LiveAnswer::Empty,
            can_bridge_commit: false,
            intermediate_sources: HashSet::new(),
            text_keys: HashMap::new(),
            omitted: HashSet::new(),
            last_seq: None,
            missing_prefix,
            can_resume: false,
            detached: false,
            prompt: None,
        }
    }

    fn preview_key(&self) -> String {
        format!("unconfirmed/{}", self.id)
    }

    fn preview_label(&self) -> Row {
        Row::Text {
            key: self.preview_key(),
            role: "notice".into(),
            text: "Unconfirmed turn".into(),
            streaming: false,
            workspace_feedback: None,
            evidence: Vec::new(),
            assistant_run_id: None,
            settled_run_id: None,
        }
    }

    fn fold_tool(&mut self, delta: &ChatToolDelta, now_ms: u64) -> Vec<Change> {
        let changes = self.fold.apply_chat_tool(&self.id, delta, now_ms);
        if !changes.is_empty()
            && matches!(
                delta.change,
                ChatToolChange::Finished {
                    presentation_omitted: true,
                    ..
                }
            )
        {
            self.omitted.insert(delta.tool_call_id.clone());
        }
        changes
    }

    fn last_row_key(&self) -> Option<&str> {
        self.fold
            .iter()
            .rev()
            .find_map(|entry| match entry {
                TranscriptEntry::Tool(row) => Some(row.id.as_str()),
                TranscriptEntry::Step(step) if step.text.is_some() => {
                    self.text_keys.get(&step.id).map(String::as_str)
                }
                _ => None,
            })
            .or_else(|| self.prompt.as_ref().map(|prompt| prompt.key.as_str()))
    }

    fn rows(&self) -> impl Iterator<Item = Row> + '_ {
        let position = match self.answer {
            LiveAnswer::Visible { position, .. } => position,
            _ => 0,
        };
        self.prompt
            .iter()
            .map(Prompt::row)
            .chain(
                self.fold
                    .iter()
                    .take(position)
                    .filter_map(|entry| self.row(entry)),
            )
            .chain(self.answer.row())
            .chain(
                self.fold
                    .iter()
                    .skip(position)
                    .filter_map(|entry| self.row(entry)),
            )
    }

    fn row(&self, entry: &TranscriptEntry) -> Option<Row> {
        match entry {
            TranscriptEntry::Tool(row) => {
                let tool_call_id = row.id.splitn(3, '/').nth(2)?.to_owned();
                let (status, duration_ms) = match row.status {
                    RowStatus::Pending => ("pending", None),
                    RowStatus::Running { .. } => ("running", None),
                    RowStatus::Ok { duration_ms } => ("ok", Some(duration_ms)),
                    RowStatus::Err { duration_ms, .. } => ("error", Some(duration_ms)),
                };
                Some(Row::Tool {
                    key: row.id.clone(),
                    run_id: self.id.clone(),
                    display_name: row.summary.display_name.clone(),
                    args_text: row.summary.args_text.clone(),
                    status,
                    duration_ms,
                    has_diff: matches!(row.body, RowBody::FileChanges(_)),
                    groupable: row.is_read_only() && !self.omitted.contains(&tool_call_id),
                    presentation_omitted: self.omitted.contains(&tool_call_id),
                    tool_call_id,
                })
            }
            TranscriptEntry::Step(step) => Some(Row::Text {
                key: self.text_keys.get(&step.id)?.clone(),
                role: "assistant".into(),
                text: step.text.clone()?,
                streaming: step.status == StepStatus::Live,
                workspace_feedback: None,
                evidence: Vec::new(),
                assistant_run_id: Some(self.id.clone()),
                settled_run_id: None,
            }),
            _ => None,
        }
    }

    fn project_changes(&mut self, changes: Vec<Change>, seq: Option<u64>, patch: &mut Patch) {
        for change in changes {
            let (id, inserted) = match change {
                Change::NeedsResync => {
                    patch.reconcile = true;
                    continue;
                }
                Change::Removed(id) => {
                    patch.remove.push(self.text_keys.remove(&id).unwrap_or(id));
                    continue;
                }
                Change::Inserted(id) => (id, true),
                Change::Updated(id) => (id, false),
            };
            let entry = self.fold.iter().rev().find(|entry| match entry {
                TranscriptEntry::Tool(row) => row.id == id,
                TranscriptEntry::Step(step) => step.id == id,
                _ => false,
            });
            if let Some(TranscriptEntry::Step(_)) = entry {
                if inserted {
                    let source = seq.map_or_else(|| id.clone(), |seq| seq.to_string());
                    self.text_keys
                        .insert(id.clone(), format!("text/{}/{source}", self.id));
                }
            }
            if let Some(row) = entry.and_then(|entry| self.row(entry)) {
                if inserted {
                    patch.insert(row);
                } else {
                    patch.update(row);
                }
            }
        }
    }
}

fn valid_page(page: &ScrollbackPage, messages: &[Message]) -> bool {
    match page.status {
        ScrollbackStatus::Ready => {
            if page.next_before.as_ref().is_some_and(|next| {
                next.is_empty()
                    || Some(next) == page.requested_before.as_ref()
                    || messages.is_empty()
            }) {
                return false;
            }
        }
        ScrollbackStatus::StaleBoundary => {
            return page.requested_before.is_some()
                && page.next_before.is_none()
                && messages.is_empty();
        }
        ScrollbackStatus::ContinuationUnavailable => {
            if page.next_before.is_some() || messages.is_empty() {
                return false;
            }
        }
    }
    let mut ids = HashSet::new();
    messages.iter().all(|message| {
        message
            .message_id
            .as_deref()
            .is_some_and(|id| !id.is_empty() && ids.insert(id))
    })
}

fn append_replay(run: Option<&LiveRun>, rows: &mut Vec<Row>, diffs: &mut HashMap<String, RowBody>) {
    let Some(run) = run else {
        return;
    };
    rows.extend(run.rows().filter(|row| matches!(row, Row::Tool { .. })));
    for entry in run.fold.iter() {
        if let TranscriptEntry::Tool(row) = entry {
            if matches!(row.body, RowBody::FileChanges(_)) {
                diffs.insert(row.id.clone(), row.body.clone());
            }
        }
    }
}

fn encode(value: impl Serialize) -> Value {
    serde_json::to_value(value).expect("chat view serialization is infallible")
}

#[cfg(test)]
#[path = "chat_panel_tests.rs"]
mod tests;

#[cfg(test)]
mod i18n_delivery {
    use super::*;

    #[test]
    fn unsupported_receipt_arguments_do_not_drop_the_terminal_event() {
        for (id, args) in [
            ("future.detail", serde_json::json!({"detail": "future"})),
            ("errors.receipt_total", serde_json::json!({})),
            ("errors.receipt_total", serde_json::json!({"reset": false})),
            ("errors.receipt_total", serde_json::json!("invalid")),
        ] {
            let mut state = ChatState::default();
            state.begin_send("question".into(), 1);
            state.resolve_send("session".into(), Some("r".into()), 2);
            let patch = state.accept(serde_json::json!({"topic":"stream.run_error", "data":{
                "run_id":"r", "seq":1, "error":"legacy {raw}", "error_code":"SPEND_EXHAUSTED",
                "message_id":id, "message_args":args
            }}));
            assert_eq!(patch["terminalRun"], "r");
            assert!(patch["activeRun"].is_null());
            assert_eq!(patch["error"], "legacy {raw}");
            assert_eq!(patch["error_code"], "SPEND_EXHAUSTED");
            assert!(patch["message_args"].is_null());
        }
    }

    #[test]
    fn early_terminal_patch_preserves_optional_receipt_fields() {
        let mut state = ChatState::default();
        state.begin_send("question".into(), 1);
        state.accept(serde_json::json!({"topic":"stream.run_error", "data":{
            "run_id":"r", "seq":1, "error":"legacy", "error_code":"SPEND_EXHAUSTED",
            "message_id":"errors.receipt_total", "message_args":{"reset":"now"}
        }}));
        let patch = state.resolve_send("session".into(), Some("r".into()), 3);
        assert_eq!(patch["error"], "legacy");
        assert_eq!(patch["error_code"], "SPEND_EXHAUSTED");
        assert_eq!(patch["message_id"], "errors.receipt_total");
        assert_eq!(patch["message_args"], serde_json::json!({"reset":"now"}));
    }
}
