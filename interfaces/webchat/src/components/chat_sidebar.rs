//
// Chat mode sidebar — agent dropdown + session list.
// Top dropdown selects agent, list shows that agent's sessions.
// Auto-refreshed via stream.session_updated Gateway events.
//
use futures::FutureExt;
use leptos::prelude::*;
use leptos_router::hooks::use_navigate;

use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::sync::Arc;

use crate::api::chat::ChatApi;
use crate::api::teams::TeamsApi;
use crate::context::DashboardState;
use crate::i18n::{t, t_string, td_string, use_i18n};
use crate::state::layout::WorkspaceState;
use crate::state::sessions::SessionMap;
use crate::views::chat::agent_identity::agent_color_for_id;
use crate::views::chat::state::{
    ChatMessage, ChatPhase, ChatState, ContextUsage, TOOL_STATUS_UNKNOWN,
};
// The topic grammar is the protocol crate's, not a view module's: the server
// classifies delivery from the same parser (`event_visibility`).
use aleph_protocol::team_topic::{parse_team_topic, TeamTopicKind};
// The wire shape of the wait lane's `pending[]` entries — the same type the
// server serializes onto `chat.history`, so a field rename there is a
// compile error here rather than a client that silently reads an empty queue.
use aleph_protocol::queue::PendingRun;

use web_sys::HtmlInputElement;

/// Await a snapshot without replacing a session that has advanced meanwhile.
/// The temporary transcript clone is a checkpoint, not another state authority.
async fn await_current_history<T>(
    dash: DashboardState,
    chat: ChatState,
    key: &str,
    load: impl std::future::Future<Output = T>,
) -> Option<T> {
    let epoch = dash.connection_epoch.get_untracked();
    let sends = chat.sends.get_untracked();
    let messages = chat.messages.get_untracked();
    let active_run = chat.active_run_id.get_untracked();
    let phase = chat.phase.get_untracked();
    let reasoning = chat.reasoning_text.get_untracked();
    let occupancy = chat.context_usage.get_untracked();
    let limit = chat.history_limit.get_untracked();
    let loaded = load.await;
    (dash.connection_epoch.try_get_untracked() == Some(epoch)
        && chat.session_key.try_get_untracked().flatten().as_deref() == Some(key)
        && chat.sends.try_get_untracked() == Some(sends)
        && chat
            .messages
            .try_with_untracked(|current| current == &messages)
            == Some(true)
        && chat.active_run_id.try_get_untracked() == Some(active_run)
        && chat.phase.try_get_untracked() == Some(phase)
        && chat.reasoning_text.try_get_untracked() == Some(reasoning)
        && chat.context_usage.try_get_untracked() == Some(occupancy)
        && chat.history_limit.try_get_untracked() == Some(limit))
    .then_some(loaded)
}

#[cfg(test)]
mod hydration_progress_tests {
    use super::{apply_history_tool, await_current_history, ChatState, DashboardState};
    use aleph_protocol::session_thread::{HistoryToolCall, HistoryToolStatus};
    use futures::{channel::oneshot, FutureExt};
    use leptos::prelude::*;

    #[test]
    fn history_tools_render_without_trace_and_merge_with_live_rows_by_run_and_call() {
        let owner = Owner::new();
        owner.with(|| {
            let chat = ChatState::new();
            let first = HistoryToolCall {
                run_id: "run-a".into(),
                call_id: "call-1".into(),
                name: "file_edit".into(),
                status: HistoryToolStatus::Succeeded,
                observed_through: 7,
                delivery_missing: true,
                duration_ms: None,
                presentation: None,
            };
            let stale = HistoryToolCall {
                status: HistoryToolStatus::Unknown,
                observed_through: 4,
                delivery_missing: false,
                ..first.clone()
            };
            let later_run = HistoryToolCall {
                run_id: "run-a-repair".into(),
                name: "file_read".into(),
                status: HistoryToolStatus::AuthorizationRefused,
                ..stale.clone()
            };
            apply_history_tool(chat, None, &first, 0, None);
            chat.start_assistant_message(&later_run.run_id);
            chat.update_tool(
                &later_run.run_id,
                &later_run.call_id,
                &later_run.name,
                "running",
                None,
            );
            apply_history_tool(chat, None, &later_run, 1, None);
            apply_history_tool(chat, None, &stale, 2, None);
            chat.update_tool(
                &first.run_id,
                &first.call_id,
                &first.name,
                "failed",
                Some(5),
            );
            let index = crate::views::chat::state::ToolIndex::new(chat);
            let first_status = index.status_of(&first.run_id, &first.call_id).unwrap();
            assert_eq!(first_status.status, "completed");
            assert!(first_status.delivery_missing);
            let repaired = index.status_of(&later_run.run_id, &first.call_id).unwrap();
            assert_eq!(repaired.status, "authorization_refused");
            assert_eq!(
                chat.messages
                    .with(|rows| rows.iter().map(|row| row.tool_calls.len()).sum::<usize>()),
                2
            );
            use crate::views::chat::timeline::{build_rows, TimelineRow};
            let timeline = chat
                .messages
                .with(|messages| build_rows(messages, |_| 0, |_| String::new(), |_| String::new()));
            assert!(timeline.iter().any(|row| {
                matches!(row, TimelineRow::ToolLine { run_id, tool }
                    if run_id == &later_run.run_id && tool.status == "authorization_refused")
            }));
        });
    }

    #[test]
    fn delayed_reconnect_traces_cannot_replace_a_new_send_or_stream() {
        let owner = Owner::new();
        let (dash, chat) = owner.with(|| (DashboardState::new(), ChatState::new()));
        dash.connection_epoch.set(7);
        chat.session_key.set(Some("agent:main:main:race".into()));
        chat.push_user_message("persisted row");
        let old_rows = chat.messages.get_untracked();
        let (history_tx, history_rx) = oneshot::channel::<()>();
        let (traces_tx, traces_rx) = oneshot::channel();
        let pending = async {
            if let Some(rows) = await_current_history(dash, chat, "agent:main:main:race", async {
                history_rx.await.unwrap();
                traces_rx.await.unwrap()
            })
            .await
            {
                chat.messages.set(rows);
            }
        };
        futures::pin_mut!(pending);
        assert!(pending.as_mut().now_or_never().is_none());
        history_tx.send(()).unwrap();
        assert!(pending.as_mut().now_or_never().is_none());
        chat.sends.update(|count| *count += 1);
        chat.push_user_message("new user bubble");
        chat.start_assistant_message("new-run");
        chat.append_chunk("new-run", "new streamed content");
        let current_rows = chat.messages.get_untracked();
        traces_tx.send(old_rows).unwrap();
        futures::executor::block_on(pending);
        assert_eq!(dash.connection_epoch.get_untracked(), 7);
        assert_eq!(
            chat.session_key.get_untracked().as_deref(),
            Some("agent:main:main:race")
        );
        assert_eq!(chat.messages.get_untracked(), current_rows);
        assert_eq!(
            chat.assistant_text_for_run("new-run"),
            "new streamed content"
        );
    }

    #[test]
    fn delayed_history_estimate_cannot_replace_live_chunks_without_a_local_send() {
        let owner = Owner::new();
        let (dash, chat) = owner.with(|| (DashboardState::new(), ChatState::new()));
        dash.connection_epoch.set(7);
        chat.session_key.set(Some("agent:main:main:race".into()));
        chat.start_assistant_message("live-run");
        chat.append_chunk("live-run", "first ");
        let old_rows = chat.messages.get_untracked();
        let (history_tx, history_rx) = oneshot::channel::<()>();
        let (traces_tx, traces_rx) = oneshot::channel::<()>();
        let (estimate_tx, estimate_rx) = oneshot::channel();
        let pending = async {
            if let Some(rows) = await_current_history(dash, chat, "agent:main:main:race", async {
                history_rx.await.unwrap();
                traces_rx.await.unwrap();
                estimate_rx.await.unwrap()
            })
            .await
            {
                chat.messages.set(rows);
            }
        };
        futures::pin_mut!(pending);
        assert!(pending.as_mut().now_or_never().is_none());
        history_tx.send(()).unwrap();
        assert!(pending.as_mut().now_or_never().is_none());
        traces_tx.send(()).unwrap();
        assert!(pending.as_mut().now_or_never().is_none());
        chat.append_chunk("live-run", "latest chunk");
        let current_rows = chat.messages.get_untracked();
        estimate_tx.send(old_rows).unwrap();
        futures::executor::block_on(pending);
        assert_eq!(chat.sends.get_untracked(), 0);
        assert_eq!(chat.messages.get_untracked(), current_rows);
        assert_eq!(
            chat.assistant_text_for_run("live-run"),
            "first latest chunk"
        );
    }

    #[test]
    fn send_progress_without_a_bubble_also_invalidates_history() {
        let owner = Owner::new();
        let (dash, chat) = owner.with(|| (DashboardState::new(), ChatState::new()));
        chat.session_key.set(Some("agent:main:main:race".into()));
        let (response_tx, response_rx) = oneshot::channel();
        let pending = await_current_history(dash, chat, "agent:main:main:race", response_rx);
        futures::pin_mut!(pending);
        assert!(pending.as_mut().now_or_never().is_none());
        chat.sends.update(|count| *count += 1);
        response_tx.send("old snapshot").unwrap();
        assert!(futures::executor::block_on(pending).is_none());
    }

    #[test]
    fn late_history_cannot_replace_live_occupancy() {
        use super::ContextUsage;
        use shared_ui_logic::transcript::project_occupancy;

        let owner = Owner::new();
        let (dash, chat) = owner.with(|| (DashboardState::new(), ChatState::new()));
        chat.session_key.set(Some("agent:main:main:race".into()));
        let (response_tx, response_rx) = oneshot::channel();
        let pending = await_current_history(dash, chat, "agent:main:main:race", response_rx);
        futures::pin_mut!(pending);
        assert!(pending.as_mut().now_or_never().is_none());
        chat.context_usage
            .set(Some(ContextUsage::Current(project_occupancy(
                Some(128_000),
                Some(512_000),
                None,
            ))));
        response_tx.send("old snapshot").unwrap();
        assert!(futures::executor::block_on(pending).is_none());
    }

    #[test]
    fn a_larger_history_window_supersedes_the_older_request() {
        let owner = Owner::new();
        let (dash, chat) = owner.with(|| (DashboardState::new(), ChatState::new()));
        chat.session_key.set(Some("agent:main:main:race".into()));
        chat.history_limit.set(40);
        let (old_tx, old_rx) = oneshot::channel();
        let old = await_current_history(dash, chat, "agent:main:main:race", old_rx);
        futures::pin_mut!(old);
        assert!(old.as_mut().now_or_never().is_none());
        chat.history_limit.set(80);
        let (new_tx, new_rx) = oneshot::channel();
        let new = await_current_history(dash, chat, "agent:main:main:race", new_rx);
        futures::pin_mut!(new);
        assert!(new.as_mut().now_or_never().is_none());
        old_tx.send(40).unwrap();
        assert!(futures::executor::block_on(old).is_none());
        new_tx.send(80).unwrap();
        assert_eq!(futures::executor::block_on(new), Some(Ok(80)));
    }

    #[test]
    fn unchanged_history_is_still_accepted() {
        let owner = Owner::new();
        let (dash, chat) = owner.with(|| (DashboardState::new(), ChatState::new()));
        chat.session_key.set(Some("agent:main:main:stable".into()));
        assert_eq!(
            futures::executor::block_on(await_current_history(
                dash,
                chat,
                "agent:main:main:stable",
                async { "persisted snapshot" },
            )),
            Some("persisted snapshot")
        );
    }
}

/// A session entry returned by the backend (`sessions.list`) — the type the
/// server constructs the row from, shared through `aleph-protocol`.
///
/// One decoder for every Panel surface; the phone history reads the same rows.
/// It used to be two hand-written copies, and they had diverged: the phone's
/// carried no dials, so tapping a row there restored the folder and dropped the
/// tier and the mode while the server kept enforcing them.
use crate::api::sessions::{SessionListRow as SessionEntry, SessionRowKnobs};
use crate::components::team_chat_entry::{enter_team_chat, AgentEntry};

/// Should a `run.session_updated` frame re-hydrate the open transcript from
/// `chat.history`?
///
/// The question is "did somebody ELSE touch this session", and the only field
/// that can answer it is `origin_run_id`. `origin_channel` cannot: every Panel
/// connection hardcodes the literal `"gui:chat"` (`api/chat.rs`), so reading
/// that literal as "my own update" is a channel-CLASS test standing in for an
/// identity test — it says "mine" for a second tab of the same user and for
/// every other member of a project room, and those turns then never appear
/// until the viewer reselects the session.
///
/// Three answers, in the order the arms take them:
/// - **No origin at all** ⇒ no run caused this. A topic/title/state edit
///   (`SessionManager::emit_session_updated`); the sidebar row already
///   refreshed above and the transcript is untouched by it.
/// - **A run we started** ⇒ skip. The live `run.*` stream already built the
///   correct transcript, and reloading over it replaces clean tool/step rows
///   with raw fallback bubbles the instant the run completes.
/// - **Anything else** ⇒ re-hydrate. An external surface (Telegram, Slack…), a
///   second tab, another room member — all runs this Panel did not start.
///
/// A run id we cannot see (`None` with a real origin) counts as somebody
/// else's. That is only reachable against a core older than this field, and it
/// is the safer half of that skew: a needless reload is cosmetic and self-heals,
/// whereas silently never showing a room peer's message is the defect this
/// predicate exists to fix.
fn session_update_needs_rehydrate(
    origin_channel: &str,
    origin_run_id: Option<&str>,
    started_here: impl Fn(&str) -> bool,
) -> bool {
    if origin_channel.is_empty() {
        return false;
    }
    origin_run_id.is_none_or(|run| !started_here(run))
}

/// Recover the latest recorded occupancy and keep its original denominator.
#[must_use]
pub(crate) fn occupancy_from_history(
    history: &[crate::api::chat::ChatMessage],
) -> Option<ContextUsage> {
    use shared_ui_logic::transcript::{project_occupancy, ContextOccupancy};

    let mut snapshots = history.iter().rev().filter_map(|message| {
        if message.role != "assistant"
            || (message.context_tokens.is_none() && message.context_window.is_none())
        {
            return None;
        }
        Some(project_occupancy(
            message.context_tokens,
            message.context_window,
            message.total_tokens,
        ))
    });
    let latest = snapshots.next()?;
    let previous = if latest == ContextOccupancy::Unknown {
        snapshots
            .find(|snapshot| matches!(snapshot, ContextOccupancy::Measured { .. }))
            .map(ContextUsage::Current)
    } else {
        None
    };
    Some(ContextUsage::with_latest(latest, previous))
}

fn apply_history_tool(
    chat: ChatState,
    workspace: Option<WorkspaceState>,
    call: &aleph_protocol::session_thread::HistoryToolCall,
    position: usize,
    timestamp: Option<i64>,
) {
    if chat.apply_history_tool(call, position, timestamp) {
        if let Some(workspace) = workspace {
            workspace.record_tool_presentation(
                &call.run_id,
                &call.call_id,
                call.presentation.clone(),
            );
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HistoryLoadOutcome<T> {
    Applied(T),
    Superseded,
    Failed,
}

/// Ownership of the visible transcript at the start of a load or reconnect.
#[derive(Clone)]
pub(crate) struct HistorySelection {
    pub(crate) key: Option<String>,
    revision: Option<u64>,
    team_id: Option<String>,
    room_project_id: Option<String>,
    limit: usize,
    epoch: u64,
    recovery_epoch: Option<u64>,
}

impl HistorySelection {
    pub(crate) fn capture(
        dash: DashboardState,
        chat: ChatState,
        sessions: SessionMap,
        recovery_epoch: Option<u64>,
    ) -> Self {
        Self {
            key: chat.session_key.get_untracked(),
            revision: sessions.selection_revision(),
            team_id: chat.team_id.get_untracked(),
            room_project_id: chat.room_project_id.get_untracked(),
            limit: chat.history_limit.get_untracked(),
            epoch: dash.connection_epoch.get_untracked(),
            recovery_epoch,
        }
    }

    pub(crate) fn is_current(
        &self,
        dash: DashboardState,
        chat: ChatState,
        sessions: SessionMap,
    ) -> bool {
        dash.connection_epoch.try_get_untracked() == Some(self.epoch)
            && self
                .recovery_epoch
                .is_none_or(|epoch| dash.current_connection_epoch() == Some(epoch))
            && self.revision.is_some()
            && sessions.selection_revision() == self.revision
            && chat.team_id.try_with_untracked(|id| id == &self.team_id) == Some(true)
            && chat
                .room_project_id
                .try_with_untracked(|id| id == &self.room_project_id)
                == Some(true)
            && chat.history_limit.try_get_untracked() == Some(self.limit)
            && chat.session_key.try_with_untracked(|key| key == &self.key) == Some(true)
    }
}

enum HistoryReadError {
    Superseded,
    TerminalChanged,
    Failed(String),
}

/// Join the durable and live cuts of one failed reply, keeping either cut's
/// missing portion. Without overlap the durable text precedes the live tail.
fn merge_failed_reply_text(durable: &mut String, live: String) {
    fn suffix_overlap(first: &str, second: &str) -> usize {
        let start = first.len().saturating_sub(second.len());
        first
            .char_indices()
            .skip_while(|&(offset, _)| offset < start)
            .find_map(|(offset, _)| {
                second
                    .starts_with(&first[offset..])
                    .then_some(first.len() - offset)
            })
            .unwrap_or_default()
    }

    if durable.contains(&live) {
        return;
    }
    if live.contains(durable.as_str()) {
        *durable = live;
        return;
    }
    let durable_overlap = suffix_overlap(durable, &live);
    let live_overlap = suffix_overlap(&live, durable);
    if live_overlap > durable_overlap {
        durable.replace_range(..live_overlap, &live);
    } else {
        if durable_overlap == 0 {
            durable.push_str("\n\n");
        }
        durable.push_str(&live[durable_overlap..]);
    }
}

/// Overlay the observed terminal reply on the rows just rebuilt by history.
/// Intermediate IDs contain a transcript offset, so matching steps use their iteration.
fn merge_terminal_reply<'a>(
    rows: &mut Vec<ChatMessage>,
    start: usize,
    run_id: &str,
    live_rows: impl Iterator<Item = &'a ChatMessage>,
) {
    let final_id = format!("assistant-{run_id}");
    for live in live_rows {
        let mut live = live.clone();
        live.tool_calls.retain(|tool| {
            let Some(durable) = rows[start..]
                .iter_mut()
                .flat_map(|row| &mut row.tool_calls)
                .find(|durable| durable.tool_id == tool.tool_id)
            else {
                return true;
            };
            // A live unknown only means the terminal frame lacked an outcome.
            if tool.status != TOOL_STATUS_UNKNOWN {
                durable.status.clone_from(&tool.status);
                durable.duration_ms = tool.duration_ms.or(durable.duration_ms);
            }
            if durable.tool_name.is_empty() {
                durable.tool_name.clone_from(&tool.tool_name);
            }
            durable.started_at_ms = tool.started_at_ms.or(durable.started_at_ms);
            false
        });

        let is_trailing = live.id == final_id;
        let matched = rows[start..].iter_mut().find(|row| {
            if is_trailing {
                row.id == final_id
            } else {
                row.is_intermediate && row.iteration == live.iteration
            }
        });
        if let Some(durable) = matched {
            if !live.content.trim().is_empty() {
                if live.is_final || durable.content.trim().is_empty() {
                    durable.content = live.content;
                    durable.text_finalized = live.text_finalized;
                } else if is_trailing && live.error.is_some() {
                    merge_failed_reply_text(&mut durable.content, live.content);
                }
            }
            durable.tool_calls.extend(live.tool_calls);
            durable.error = live.error.or(durable.error.take());
            durable.model_info = live.model_info.or(durable.model_info.take());
            durable.agent_id = live.agent_id.or(durable.agent_id.take());
            durable.timestamp = durable.timestamp.or(live.timestamp);
            durable.iteration = durable.iteration.or(live.iteration);
            durable.is_final |= live.is_final;
        } else if is_trailing || !live.content.trim().is_empty() || !live.tool_calls.is_empty() {
            let before = rows[start..]
                .iter()
                .position(|row| {
                    !is_trailing
                        && (row.id == final_id
                            || (row.is_intermediate && row.iteration > live.iteration))
                })
                .map_or(rows.len(), |offset| start + offset);
            // A replayed step can already use the offset from the live view.
            if rows[start..].iter().any(|row| row.id == live.id) {
                live.id = (rows.len()..)
                    .map(|offset| format!("intermediate-{run_id}-{offset}"))
                    .find(|id| rows[start..].iter().all(|row| row.id != *id))
                    .expect("finite transcript has an unused step ID");
            }
            rows.insert(before, live);
        }
    }
}

struct ReplayPlacement {
    durable: usize,
    replay: RangeInclusive<usize>,
    fallback_user: Option<usize>,
}

/// Collect monotonic history anchors. Each one carries the preceding replay
/// rows that have no durable position of their own.
fn collect_replay_placements(
    placements: &mut Vec<ReplayPlacement>,
    durable_assistants: &HashMap<u64, usize>,
    rows: &[ChatMessage],
    replay_start: usize,
    mut fallback_user: Option<usize>,
    replayed_text: Vec<(u64, String)>,
) {
    let sources: HashMap<_, _> = replayed_text
        .into_iter()
        .map(|(seq, id)| (id, seq))
        .collect();
    let replay = &rows[replay_start..];
    // Starting a run can sink the previous run's completed plan.
    let Some(start) = replay.iter().position(|row| row.plan_archive.is_none()) else {
        return;
    };
    let mut group_start = replay_start + start;
    let mut previous = placements.last().map(|placement| placement.durable);
    let mut run_placements = Vec::new();
    for (offset, row) in replay.iter().enumerate().skip(start) {
        let Some(&durable) = sources
            .get(&row.id)
            .and_then(|seq| durable_assistants.get(seq))
        else {
            continue;
        };
        if durable >= replay_start || previous.is_some_and(|index| durable <= index) {
            return;
        }
        let end = replay_start + offset;
        run_placements.push(ReplayPlacement {
            durable,
            replay: group_start..=end,
            // The durable user can be outside this window. Move only its
            // local attachment fallback, with the first accepted anchor.
            fallback_user: fallback_user.take().filter(|&user| user > durable),
        });
        group_start = end + 1;
        previous = Some(durable);
    }
    placements.extend(run_placements);
}

fn place_replayed_history(rows: &mut Vec<ChatMessage>, placements: Vec<ReplayPlacement>) {
    let mut original: Vec<_> = rows.drain(..).map(Some).collect();
    let mut placements = placements.into_iter().peekable();
    for index in 0..original.len() {
        if placements
            .peek()
            .is_some_and(|placement| placement.durable == index)
        {
            let placement = placements.next().expect("placement exists at this row");
            if let Some(user) = placement.fallback_user {
                rows.push(original[user].take().expect("fallback user has one anchor"));
            }
            let timestamp = original[index].take().and_then(|row| row.timestamp);
            let (anchor, preceding) = original[placement.replay]
                .split_last_mut()
                .expect("replay group has an anchor");
            rows.extend(
                preceding
                    .iter_mut()
                    .map(|row| row.take().expect("replay groups do not overlap")),
            );
            let mut anchor = anchor.take().expect("anchor belongs to one group");
            anchor.timestamp = timestamp.or(anchor.timestamp);
            rows.push(anchor);
        } else if let Some(row) = original[index].take() {
            rows.push(row);
        }
    }
}

/// Load and apply the current history window, with best-effort trace enrichment.
async fn hydrate_session_history(
    dash: DashboardState,
    chat: ChatState,
    workspace: Option<WorkspaceState>,
    sessions: SessionMap,
    selection: &HistorySelection,
    locale: crate::i18n::Locale,
) -> HistoryLoadOutcome<(Option<String>, Vec<PendingRun>)> {
    let Some(key) = selection.key.as_deref() else {
        return HistoryLoadOutcome::Superseded;
    };
    let is_current = || selection.is_current(dash, chat, sessions);
    if !is_current() {
        return HistoryLoadOutcome::Superseded;
    }
    let recovery = selection.recovery_epoch.is_some();
    let observed_terminals = recovery.then(|| chat.observe_recovery_terminals());
    let limit = selection.limit;
    let sends = chat.sends.get_untracked();
    let starting_run = chat.active_run_id.get_untracked();
    let starting_routes = selection
        .recovery_epoch
        .and_then(|_| sessions.conv_for_session_key(key))
        .map(|conv| (conv, sessions.routed_runs_for(conv)));
    let starting_phase = chat.phase.get_untracked();
    let starting_plan = chat.plan.get_untracked();
    let starting_archives = recovery.then(|| {
        chat.messages.with_untracked(|rows| {
            rows.iter()
                .filter(|row| row.plan_archive.is_some())
                .map(|row| row.id.clone())
                .collect::<std::collections::HashSet<_>>()
        })
    });
    let check_read = |terminal_revision| {
        if !is_current()
            || chat.sends.try_get_untracked() != Some(sends)
            || (!recovery
                && chat.active_run_id.try_with_untracked(|current| {
                    starting_run.is_none() || current == &starting_run
                }) != Some(true))
        {
            return Err(HistoryReadError::Superseded);
        }
        match chat.live_terminal_revision() {
            Some(revision) if Some(revision) == terminal_revision => Ok(()),
            Some(_) => Err(HistoryReadError::TerminalChanged),
            None => Err(HistoryReadError::Superseded),
        }
    };
    let session_running =
        || selection.recovery_epoch.is_none() || sessions.is_running_session_key_untracked(key);
    let crossed_peer_rows = |starting: &std::collections::HashSet<String>| {
        chat.messages.with_untracked(|rows| {
            rows.iter()
                .any(|row| row.id.starts_with("peer-") && !starting.contains(&row.id))
        })
    };
    let read = |terminal_revision| async move {
        let loaded = ChatApi::history(&dash, key, Some(limit)).await;
        check_read(terminal_revision)?;
        let loaded = loaded.map_err(HistoryReadError::Failed)?;
        let run_ids: Vec<String> = {
            let mut seen = std::collections::HashSet::new();
            loaded
                .messages
                .iter()
                .filter(|m| m.role == "assistant")
                .filter_map(|m| m.run_id.clone())
                .filter(|r| seen.insert(r.clone()))
                .collect()
        };
        let traces = if run_ids.is_empty() {
            std::collections::HashMap::new()
        } else {
            let traces = crate::api::trace::TraceApi::by_runs(
                &dash,
                key,
                run_ids,
                loaded.durable_tool_history,
            )
            .await;
            check_read(terminal_revision)?;
            match traces {
                Ok(runs) => runs,
                Err(e) => {
                    leptos::logging::warn!("trace.by_runs failed: {e}");
                    std::collections::HashMap::new()
                }
            }
        };
        Ok((loaded, traces))
    };
    let load = async {
        let mut retried_terminal = false;
        let mut retried_peer = false;
        // Each kind of overlap can request one fresh cut.
        for _ in 0..3 {
            let terminal_revision = chat.live_terminal_revision();
            check_read(terminal_revision)?;
            let starting_peers = if recovery {
                chat.messages.with_untracked(|rows| {
                    rows.iter()
                        .filter(|row| row.id.starts_with("peer-"))
                        .map(|row| row.id.clone())
                        .collect()
                })
            } else {
                std::collections::HashSet::new()
            };
            let (loaded, traces) = match read(terminal_revision).await {
                Err(HistoryReadError::TerminalChanged) if recovery && !retried_terminal => {
                    retried_terminal = true;
                    continue;
                }
                result => result?,
            };
            // Older Core replies cannot identify an attributed row. Take one
            // fresh cut after the observed overlap, keeping the live view if
            // another peer arrives while that cut is in flight.
            let unidentified_peer = loaded.messages.iter().any(|row| {
                row.role == "user" && row.author_user_id.is_some() && row.source_seq.is_none()
            });
            if recovery && unidentified_peer && crossed_peer_rows(&starting_peers) {
                if retried_peer {
                    return Err(HistoryReadError::Superseded);
                }
                retried_peer = true;
                continue;
            }
            return Ok((loaded, traces, starting_peers));
        }
        unreachable!("each overlap can only retry once")
    };
    let loaded = if recovery {
        Some(load.await)
    } else {
        await_current_history(dash, chat, key, load).await
    };
    match loaded {
        Some(Ok((loaded, traces, starting_peers))) => {
            let terminal_runs = observed_terminals
                .map(|runs| std::mem::take(&mut *runs.lock().unwrap()))
                .unwrap_or_default();
            let crossed_terminal = !terminal_runs.is_empty();
            // The running set can still describe the cut before a terminal
            // frame. A history reply must never rebind that settled run.
            let active_run = loaded.active_run.filter(|id| !terminal_runs.contains(id));
            let pending: Vec<_> = loaded
                .pending
                .into_iter()
                .filter(|run| !terminal_runs.contains(&run.run_id))
                .collect();
            let history = loaded.messages;
            // Persisted rows omit the in-flight assistant output. Replay can
            // also change the active run as it reconstructs older turns.
            let current_run = chat.active_run_id.get_untracked();
            let is_reported_run = |run_id: &str| {
                session_running()
                    && (active_run.as_deref() == Some(run_id)
                        || pending.iter().any(|p| p.run_id == run_id))
            };
            let live = current_run.clone().filter(|run_id| is_reported_run(run_id));
            // A different live admission since the request owns the view.
            // The pre-request route can instead be the run that ended offline.
            if let Some((conv, routes)) = starting_routes {
                let starting_run_settled = current_run.is_none()
                    && starting_run
                        .as_ref()
                        .is_some_and(|id| terminal_runs.contains(id));
                if live.is_none() && current_run != starting_run && !starting_run_settled {
                    return HistoryLoadOutcome::Superseded;
                }
                for run_id in routes.into_iter().filter(|id| !is_reported_run(id)) {
                    if sessions.route_lookup(&run_id) == Some(conv) {
                        sessions.settle_run(&run_id);
                    }
                    chat.settle_abandoned_run(&run_id);
                }
                if let Some(run_id) = current_run.as_deref().filter(|id| !is_reported_run(id)) {
                    chat.settle_abandoned_run(run_id);
                }
            }
            let mut attachment_rows = std::collections::HashMap::new();
            let running = session_running();
            let run_ids = terminal_runs.iter().chain(
                active_run
                    .iter()
                    .chain(pending.iter().map(|run| &run.run_id))
                    .filter(|_| running),
            );
            chat.messages.with_untracked(|messages| {
                for run_id in run_ids {
                    let id = ChatState::attachment_row_id(run_id);
                    if let Some(row) = messages.iter().find(|row| {
                        row.role == "user" && row.id == id && !row.attachments.is_empty()
                    }) {
                        attachment_rows.insert(id, row.clone());
                    }
                }
            });
            let durable_terminal_users: std::collections::HashSet<_> = history
                .iter()
                .filter(|row| row.role == "user")
                .filter_map(|row| row.run_id.as_ref())
                .filter(|run| terminal_runs.contains(*run))
                .collect();
            let current_phase = chat.phase.get_untracked();
            // A run that was queued when history was read may have been
            // admitted while that reply was in flight.
            let live_admitted = live.is_some()
                && (current_phase == ChatPhase::Streaming
                    || (current_phase == ChatPhase::Thinking
                        && (current_run != starting_run || current_phase != starting_phase)));
            let preserve_run_state = live.is_some() || crossed_terminal;
            let live_usage = preserve_run_state
                .then(|| chat.context_usage.get_untracked())
                .flatten();
            let current_plan = chat.plan.get_untracked();
            let preserve_plan = crossed_terminal
                || (live.is_some() && (current_plan != starting_plan || loaded.plan.is_none()));
            let live_cache = preserve_run_state.then(|| chat.live_cache_pct.get_untracked());
            let live_retry = preserve_run_state.then(|| chat.provider_retry.get_untracked());
            let unseen_artifacts = workspace.map(|ws| {
                if preserve_run_state {
                    ws.unseen_artifacts.get_untracked()
                } else {
                    0
                }
            });
            let durable_peers: std::collections::HashSet<String> = history
                .iter()
                .filter(|row| row.role == "user")
                .filter_map(|row| row.source_seq.map(ChatState::peer_message_row_id))
                .collect();
            let assistant = live.as_ref().map(|run| format!("assistant-{run}"));
            let intermediate = live.as_ref().map(|run| format!("intermediate-{run}-"));
            let is_live_assistant_row = |id: &str| {
                assistant.as_deref() == Some(id)
                    || intermediate
                        .as_ref()
                        .is_some_and(|prefix| id.starts_with(prefix))
            };
            let mut tail_rows = chat.messages.with_untracked(|messages| {
                messages
                    .iter()
                    .filter(|row| {
                        is_live_assistant_row(&row.id)
                            || (crossed_terminal
                                && row.plan_archive.is_some()
                                && starting_archives
                                    .as_ref()
                                    .is_some_and(|ids| !ids.contains(&row.id)))
                            || (selection.recovery_epoch.is_some()
                                && row.id.starts_with("peer-")
                                && !starting_peers.contains(&row.id)
                                && !durable_peers.contains(&row.id))
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            });
            let terminal_rows = if crossed_terminal {
                chat.messages.with_untracked(|messages| {
                    messages
                        .iter()
                        .filter(|row| row.role == "assistant")
                        .filter_map(|row| {
                            let run = crate::views::chat::messages::run_id_from_message_id(&row.id);
                            terminal_runs.contains(&run).then(|| (run, row.clone()))
                        })
                        .collect::<Vec<_>>()
                })
            } else {
                Vec::new()
            };
            let live_reasoning = preserve_run_state.then(|| chat.reasoning_text.get_untracked());
            // What sits above the window we are about to render. `total` is
            // the server counting its own rows; the page length is the
            // fallback guess for a core that does not report it. Derived in
            // one place (`history_window_gap`) so the control cannot drift
            // from the numbers it is describing.
            let (has_more, above) =
                crate::views::chat::state::history_window_gap(history.len(), limit, loaded.total);
            chat.history_has_more.set(has_more);
            chat.history_above.set(above);
            // Transcript, metadata and plan commit without an intervening
            // await. The optional gauge estimate must not delay their render.
            let usage = occupancy_from_history(&history);
            let needs_estimate = usage.is_none()
                && !matches!(
                    live_usage,
                    Some(ContextUsage::Current(_) | ContextUsage::Previous(_))
                );
            if let Some(real) = live_usage
                .filter(|usage| matches!(usage, ContextUsage::Current(_)))
                .or(usage)
            {
                chat.context_usage.set(Some(real));
            }
            chat.messages.set(Vec::new());
            if crossed_terminal {
                chat.plan.set(None);
            }
            let mut rendered_terminals = std::collections::HashSet::new();
            let mut durable_assistants = HashMap::new();
            let mut fallback_terminal_users = HashMap::new();
            let mut replay_placements = Vec::new();
            let mut tools = shared_ui_logic::transcript::merge_history_tool_calls(
                history
                    .iter()
                    .enumerate()
                    .filter_map(|(index, row)| row.tool_call.as_ref().map(|call| (index, call))),
            )
            .into_iter()
            .peekable();
            for (i, m) in history.iter().enumerate() {
                let terminal_run = m
                    .run_id
                    .as_ref()
                    .filter(|run| m.role == "assistant" && terminal_runs.contains(*run));
                if let Some(run) = terminal_run {
                    if rendered_terminals.insert(run) && !durable_terminal_users.contains(run) {
                        if let Some(row) =
                            attachment_rows.remove(&ChatState::attachment_row_id(run))
                        {
                            chat.messages.update(|rows| {
                                fallback_terminal_users.insert(run, rows.len());
                                rows.push(row);
                            });
                        }
                    }
                }
                // Replay at the last assistant row for the run. Earlier durable
                // rows can still carry text of their own.
                let terminal_reply = terminal_run.filter(|run| {
                    !history[i + 1..]
                        .iter()
                        .any(|row| row.role == "assistant" && row.run_id.as_ref() == Some(*run))
                });
                let reply_start = chat.messages.with_untracked(Vec::len);
                let ts = m
                    .timestamp
                    .as_deref()
                    .and_then(crate::views::chat::timeline::parse_wire_timestamp);

                if m.tool_call.is_some() {
                    if tools.peek().is_some_and(|(position, _)| *position == i) {
                        if let Some((_, call)) = tools.next() {
                            apply_history_tool(chat, workspace, call, i, ts);
                        }
                    }
                    continue;
                }

                let traced = m.role == "assistant"
                    && (terminal_run.is_none() || terminal_reply.is_some())
                    && m.run_id
                        .as_deref()
                        .and_then(|r| traces.get(r))
                        .map(|evs| !evs.is_empty())
                        .unwrap_or(false);

                let mut replayed_text = Vec::new();
                let replayed = if traced {
                    if let (Some(run), Some(ws)) = (m.run_id.as_deref(), workspace) {
                        let evs = traces.get(run).cloned().unwrap_or_default();
                        let live_payloads = terminal_reply.map(|_| {
                            ws.tool_payloads.with_untracked(|payloads| {
                                payloads
                                    .iter()
                                    .filter(|((id, _), _)| id == run)
                                    .map(|(key, payload)| (key.clone(), payload.clone()))
                                    .collect::<Vec<_>>()
                            })
                        });
                        let failed_reply_source = m.source_seq.filter(|_| {
                            terminal_reply.is_some()
                                && terminal_rows
                                    .iter()
                                    .any(|(id, row)| id == run && row.error.is_some())
                        });
                        replayed_text = crate::views::chat::events::replay_run(
                            chat,
                            ws,
                            run,
                            &evs,
                            &m.content,
                            failed_reply_source,
                            locale,
                        );
                        if let Some(live_payloads) = live_payloads {
                            ws.tool_payloads.update(|payloads| {
                                for (key, live) in live_payloads {
                                    let durable = payloads.entry(key).or_default();
                                    durable.args = durable.args.take().or(live.args);
                                    if let Some(result) =
                                        live.result.filter(|result| !result.is_null())
                                    {
                                        // Replay can fill in details for the same outcome.
                                        // Keep the live result if the durable cut disagrees.
                                        if durable.result.as_ref().is_none_or(|prior| {
                                            prior.is_null()
                                                || prior.get("Error").is_some()
                                                    != result.get("Error").is_some()
                                        }) {
                                            durable.result = Some(result);
                                        }
                                    }
                                }
                            });
                        }
                        // Stamp the final bubble's timestamp from history
                        // so day separators stay correct.
                        let target = format!("assistant-{run}");
                        chat.messages.update(|msgs| {
                            if let Some(b) = msgs.iter_mut().rev().find(|b| b.id == target) {
                                b.timestamp = ts;
                            }
                        });
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };

                // Fall back to a plain bubble whenever replay did NOT
                // run — including the unreachable "traced but no
                // workspace" case, so a row is never silently dropped.
                // Skip the empty assistant placeholder a tool-call turn leaves
                // behind (text-less turn) so a trace-less reload doesn't render
                // blank bubbles. `role="tool"` rows keep their content and
                // render compactly via the timeline's tool-fallback row.
                let (row_id, attachments) = if m.role == "user" {
                    let local_id = m.run_id.as_deref().map(ChatState::attachment_row_id);
                    let local_row = local_id.as_ref().and_then(|id| attachment_rows.remove(id));
                    let row_id = if local_row.is_some() {
                        local_id
                    } else {
                        m.source_seq
                            .map(ChatState::peer_message_row_id)
                            .or(local_id)
                    };
                    (
                        row_id,
                        local_row.map_or_else(Vec::new, |row| row.attachments),
                    )
                } else {
                    let id = if terminal_run.is_some() {
                        terminal_reply.map(|run| format!("assistant-{run}"))
                    } else {
                        m.run_id.clone()
                    };
                    (id, Vec::new())
                };
                if !replayed && (!m.content.trim().is_empty() || !attachments.is_empty()) {
                    chat.messages.update(|msgs| {
                        if let Some(seq) = m.source_seq.filter(|_| m.role == "assistant") {
                            durable_assistants.insert(seq, msgs.len());
                        }
                        msgs.push(crate::views::chat::state::ChatMessage {
                            timestamp: ts,
                            id: row_id.unwrap_or_else(|| format!("hist-{i}")),
                            role: m.role.clone(),
                            content: m.content.clone(),
                            attachments,
                            tool_calls: vec![],
                            is_streaming: false,
                            is_intermediate: false,
                            error: None,
                            model_info: None,
                            iteration: None,
                            is_final: terminal_reply.is_some(),
                            text_finalized: terminal_reply.is_some(),
                            agent_id: None,
                            plan_archive: None,
                            // The room member who typed this turn (P2 Task
                            // 6/8), when it was sent inside a project room.
                            author_user_id: m.author_user_id.clone(),
                        });
                    });
                }
                if let Some(run) = terminal_reply {
                    let live_rows = terminal_rows
                        .iter()
                        .filter_map(|(id, row)| (id == run).then_some(row));
                    chat.messages
                        .update(|rows| merge_terminal_reply(rows, reply_start, run, live_rows));
                }
                if !replayed_text.is_empty() {
                    chat.messages.with_untracked(|rows| {
                        collect_replay_placements(
                            &mut replay_placements,
                            &durable_assistants,
                            rows,
                            reply_start,
                            terminal_reply
                                .and_then(|run| fallback_terminal_users.get(run).copied()),
                            replayed_text,
                        );
                    });
                }
            }
            if !replay_placements.is_empty() {
                chat.messages
                    .update(|rows| place_replayed_history(rows, replay_placements));
            }

            // Loading an existing session = all activity already "seen";
            // clear the live-only badge + active-iteration marker that
            // replay set.
            if let Some((ws, unseen)) = workspace.zip(unseen_artifacts) {
                ws.unseen_artifacts.set(unseen);
            }

            // The durable execution list, applied AFTER the replay loop.
            //
            // Order is the whole point. `replay_run` feeds every persisted
            // `tool_call_completed` back through the same projection the live
            // stream uses, so the Todo strip gets rebuilt from the trace — and
            // that trace is the deliberately lossy mirror, replayed with none
            // of the `settle_plan` reconciliation the live path has. Whatever
            // it produced is a guess; this is the file the model works, so it
            // speaks last.
            //
            // Applied only when the server actually sent one. `None` is
            // ambiguous — no list, or a core too old to have the field — and
            // clearing on ambiguity would take the strip away from the very
            // clients that just got it back.
            // `settle_plan`, not a hand-rolled `apply_plan_update` — the two
            // are not the same and the difference is visible. Settling also
            // SINKS a finished plan into the transcript, which is the terminal
            // state the live client is already in; showing it without sinking
            // pins a 100%-done checklist above this client's composer, and the
            // next turn then sinks it a second time — a duplicate archive
            // capsule, observed on a real machine (2026-08-10). Two clients of
            // one conversation disagreeing is the exact defect this whole
            // wiring exists to remove, so the cold path has to land on the same
            // state, not merely on the same data.
            if preserve_plan {
                chat.plan.set(current_plan);
            } else if let Some(plan) = loaded.plan {
                chat.settle_plan(Some(&plan));
            }
            if let Some(cache) = live_cache {
                chat.live_cache_pct.set(cache);
            }
            if let Some(retry) = live_retry {
                chat.provider_retry.set(retry);
            }

            // What the PREVIOUS run did, as the last row of the transcript —
            // the one fact the rows above cannot express, because a run cut off
            // mid-tool persists exactly what a run that finished persists.
            // Pushed after the replay loop so it sits at the bottom, where a
            // freshly-attached client is already looking.
            if let Some(notice) = loaded
                .last_run
                .as_ref()
                .filter(|last| {
                    last.disposition() != aleph_protocol::LastRunDisposition::Interrupted
                        || active_run.is_none()
                        || last.run_id != active_run
                        || !session_running()
                })
                .and_then(|lr| last_run_notice(lr, locale))
            {
                chat.messages.update(|msgs| {
                    msgs.push(crate::views::chat::state::ChatMessage {
                        timestamp: None,
                        id: "last-run-notice".to_string(),
                        role: "system".to_string(),
                        content: notice,
                        attachments: Vec::new(),
                        tool_calls: vec![],
                        is_streaming: false,
                        is_intermediate: false,
                        error: None,
                        model_info: None,
                        iteration: None,
                        is_final: false,
                        text_finalized: false,
                        agent_id: None,
                        plan_archive: None,
                        author_user_id: None,
                    });
                });
            }

            if let Some(row) = active_run
                .as_deref()
                .and_then(|run_id| attachment_rows.remove(&ChatState::attachment_row_id(run_id)))
            {
                chat.messages.update(|messages| messages.push(row));
            }
            chat.messages.update(|messages| {
                tail_rows.retain(|row| {
                    if row.plan_archive.is_some() {
                        if let Some(replayed) = messages.iter_mut().find(|m| m.id == row.id) {
                            // Keep the live snapshot at the replayed event's position.
                            *replayed = row.clone();
                            return false;
                        }
                    }
                    true
                });
                messages.retain(|message| tail_rows.iter().all(|row| row.id != message.id));
                for (run, row) in terminal_rows {
                    if !rendered_terminals.contains(&run) {
                        if let Some(user) =
                            attachment_rows.remove(&ChatState::attachment_row_id(&run))
                        {
                            messages.push(user);
                        }
                        messages.push(row);
                    }
                }
                for run in &terminal_runs {
                    if let Some(user) = attachment_rows.remove(&ChatState::attachment_row_id(run)) {
                        messages.push(user);
                    }
                }
                messages.extend(tail_rows);
            });
            if let Some(reasoning) = live_reasoning {
                chat.active_run_id.set(live.clone());
                chat.phase.set(current_phase);
                chat.reasoning_text.set(reasoning);
            }
            // An active run's bubble belongs above the later queued messages.
            if !live_admitted && active_run.is_some() {
                follow_history_run(chat, sessions, selection, active_run.as_deref(), &pending);
            }

            for run in pending
                .iter()
                .filter(|run| active_run.as_ref() != Some(&run.run_id))
            {
                if let Some(row) =
                    attachment_rows.remove(&ChatState::attachment_row_id(&run.run_id))
                {
                    chat.messages.update(|messages| {
                        // A queued run admitted during the history request can
                        // already have assistant output in the preserved tail.
                        let before_assistant =
                            if live_admitted && live.as_ref() == Some(&run.run_id) {
                                messages
                                    .iter()
                                    .position(|message| is_live_assistant_row(&message.id))
                            } else {
                                None
                            };
                        messages.insert(before_assistant.unwrap_or(messages.len()), row);
                    });
                }
            }
            if !live_admitted && active_run.is_none() {
                follow_history_run(chat, sessions, selection, active_run.as_deref(), &pending);
            }

            #[cfg(all(target_arch = "wasm32", feature = "runtime-qa"))]
            if let Some(window) = web_sys::window() {
                // Observe the production replay commit; the QA driver waits for a frame after it.
                let applied = js_sys::Object::new();
                let _ = js_sys::Reflect::set(&applied, &"session_key".into(), &key.into());
                let _ = js_sys::Reflect::set(
                    &applied,
                    &"connection_epoch".into(),
                    &wasm_bindgen::JsValue::from_f64(dash.connection_epoch.get_untracked() as f64),
                );
                let _ =
                    js_sys::Reflect::set(&window, &"__alephPanelQaHistoryApplied".into(), &applied);
            }

            chat.history_apply_revision
                .update(|revision| *revision = revision.wrapping_add(1));
            #[cfg(target_arch = "wasm32")]
            if needs_estimate {
                leptos::task::spawn_local(update_history_estimate(
                    dash,
                    chat,
                    sessions,
                    selection.clone(),
                ));
            }
            #[cfg(not(target_arch = "wasm32"))]
            let _ = needs_estimate;
            HistoryLoadOutcome::Applied((active_run, pending))
        }
        Some(Err(HistoryReadError::Failed(e))) => {
            leptos::logging::error!("Failed to load history: {e}");
            HistoryLoadOutcome::Failed
        }
        _ => HistoryLoadOutcome::Superseded,
    }
}

#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn update_history_estimate(
    dash: DashboardState,
    chat: ChatState,
    sessions: SessionMap,
    selection: HistorySelection,
) -> impl std::future::Future<Output = ()> {
    let apply = chat.history_apply_revision.get_untracked();
    let sends = chat.sends.get_untracked();
    let usage = chat.context_usage.get_untracked();
    async move {
        let Some(key) = selection.key.as_deref() else {
            return;
        };
        let Ok(estimate) = ChatApi::context_estimate(&dash, key).await else {
            return;
        };
        if selection.is_current(dash, chat, sessions)
            && chat.history_apply_revision.try_get_untracked() == Some(apply)
            && chat.sends.try_get_untracked() == Some(sends)
            && chat.context_usage.try_get_untracked() == Some(usage)
            && !matches!(
                usage,
                Some(ContextUsage::Current(_) | ContextUsage::Previous(_))
            )
        {
            chat.context_usage.set(estimate.map(|estimate| {
                ContextUsage::Estimate(shared_ui_logic::transcript::project_occupancy(
                    Some(estimate.used_tokens),
                    Some(estimate.window_tokens),
                    None,
                ))
            }));
        }
    }
}

/// The one sentence this Panel says about a conversation's newest run, or
/// `None` when there is nothing to say.
///
/// The numbers are the server's reduction rendered — `RunProgressView` and the
/// dangling list — never recounted from the transcript: two derivations of "how
/// far did it get" are two answers and the wrong one is unfalsifiable here.
///
/// `inspected == false` is the list face's answer (the word and nothing else),
/// and the counts are withheld then rather than printed as zeroes, which would
/// read as "nothing was lost" off a face that never looked.
///
/// Not keyed on `disposition == interrupted`. A log holding dispatched calls
/// that never came back but no run marker at all reduces to `never_ran`, and a
/// log the reducer refused to `log_inconsistent` — both are runs nobody can
/// vouch for, and a notice that skipped them would leave calls the server
/// produced rendered by nobody (criterion #17).
#[must_use]
pub(crate) fn last_run_notice(
    last_run: &aleph_protocol::LastRunState,
    locale: crate::i18n::Locale,
) -> Option<String> {
    use aleph_protocol::LastRunDisposition as D;

    // One split, from the protocol's own count: the calls the log proves
    // never completed, and the rest, whose outcome nobody can vouch for. Both
    // halves are `None` together — the list face never looked.
    let counts = last_run
        .dangling()
        .zip(last_run.never_completed_count())
        .map(|(d, never_completed)| (d.len() - never_completed, never_completed));
    let parked_line =
        |m: usize| td_string!(locale, narration.last_run_parked, parked = m as i64).to_string();
    let with_parked = |base: String, m: usize| {
        if m > 0 {
            format!("{base}; {}", parked_line(m))
        } else {
            base
        }
    };
    match last_run.disposition() {
        D::LogInconsistent => {
            // The server always names at least one tag on this path; an empty
            // list would be a core that refused a log without saying why, and
            // an em dash says that rather than inventing a reason.
            let tags = if last_run.contradictions.is_empty() {
                "—".to_string()
            } else {
                last_run.contradictions.join(", ")
            };
            Some(td_string!(locale, narration.last_run_log_inconsistent, tags = tags).to_string())
        }
        D::Interrupted => Some(match (last_run.progress, counts) {
            (Some(p), Some((unknown, never_completed))) => with_parked(
                td_string!(
                    locale,
                    narration.last_run_interrupted,
                    answered = i64::from(p.tool_calls_answered),
                    dispatched = i64::from(p.tool_calls_dispatched),
                    unknown = unknown as i64
                )
                .to_string(),
                never_completed,
            ),
            _ => td_string!(locale, narration.last_run_interrupted_plain).to_string(),
        }),
        D::Unrecognized => Some(
            td_string!(
                locale,
                narration.last_run_unknown_state,
                word = last_run.disposition.clone()
            )
            .to_string(),
        ),
        // No numbers: nothing ran, so there is nothing to count. The server
        // stopped between the seed and the run's own marker, and recovery
        // retries the message.
        D::Unanswered => Some(td_string!(locale, narration.last_run_unanswered).to_string()),
        D::Clean | D::NeverRan => match counts {
            Some((unknown, never_completed)) if unknown > 0 => Some(with_parked(
                td_string!(locale, narration.last_run_dangling, count = unknown as i64).to_string(),
                never_completed,
            )),
            Some((0, never_completed)) if never_completed > 0 => Some(parked_line(never_completed)),
            _ => None,
        },
    }
}

/// The sidebar row's badge for a conversation whose newest run needs attention,
/// beside the mode badge — or `None`, which is most rows.
///
/// The list face carries the disposition word and nothing else (its
/// `LastRunState::dangling` deliberately answers `None`), so this reads the
/// word. It is the same rule [`last_run_notice`] applies, narrowed to what fits
/// in a badge.
#[must_use]
pub(crate) fn run_badge(session: &SessionEntry) -> Option<RunBadge> {
    use aleph_protocol::LastRunDisposition as D;

    let last_run = session.last_run.as_ref()?;
    let dangling = last_run.dangling().is_some_and(|d| !d.is_empty());
    match last_run.disposition() {
        D::Interrupted => Some(RunBadge::Interrupted),
        D::LogInconsistent => Some(RunBadge::LogInconsistent),
        D::Unrecognized => Some(RunBadge::Unknown),
        D::Unanswered => Some(RunBadge::Unanswered),
        D::Clean | D::NeverRan if dangling => Some(RunBadge::Interrupted),
        D::Clean | D::NeverRan => None,
    }
}

/// What a session row's run badge says, decided once and worded per surface.
///
/// The decision and the wording are split because the wording is localised and
/// the decision is not: the wide sidebar and the phone history both call
/// [`run_badge`], and a second `match` over dispositions in either of them
/// would be a second rule to keep in step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunBadge {
    /// The run was cut off, or left tool calls with no receipt.
    Interrupted,
    /// The reducer refused this session's log.
    LogInconsistent,
    /// The server used a disposition word this build does not know.
    Unknown,
    /// The last user message reached the server and no run answered it.
    Unanswered,
}

impl RunBadge {
    /// This badge in the viewer's language.
    #[must_use]
    pub(crate) fn label(self, i18n: crate::i18n::I18nCtx) -> String {
        match self {
            Self::Interrupted => t_string!(i18n, chat.run_badge_interrupted).to_string(),
            Self::LogInconsistent => t_string!(i18n, chat.run_badge_log_inconsistent).to_string(),
            Self::Unknown => t_string!(i18n, chat.run_badge_unknown).to_string(),
            Self::Unanswered => t_string!(i18n, chat.run_badge_unanswered).to_string(),
        }
    }
}

/// Load the selected transcript and follow any turn already in flight.
pub(crate) async fn hydrate_and_follow(
    dash: DashboardState,
    chat: ChatState,
    workspace: Option<WorkspaceState>,
    sessions: SessionMap,
    selection: HistorySelection,
    locale: crate::i18n::Locale,
) -> HistoryLoadOutcome<(Option<String>, Vec<PendingRun>)> {
    hydrate_session_history(dash, chat, workspace, sessions, &selection, locale).await
}

fn follow_history_run(
    chat: ChatState,
    sessions: SessionMap,
    selection: &HistorySelection,
    active_run: Option<&str>,
    pending: &[PendingRun],
) {
    let Some(key) = selection.key.as_deref() else {
        return;
    };
    let Some(conv) = sessions.conv_for_session_key(key) else {
        return;
    };
    if sessions.active_conv() != Some(conv)
        || (selection.recovery_epoch.is_some() && !sessions.is_running_session_key_untracked(key))
    {
        return;
    }

    let current = chat.active_run_id.get_untracked();
    let queued = current
        .as_deref()
        .and_then(|id| pending.iter().find(|p| p.run_id == id));
    let (run_id, ahead) = if let Some(entry) = queued {
        (entry.run_id.as_str(), Some(entry.ahead))
    } else if let Some(run_id) = active_run {
        (run_id, None)
    } else if let Some(entry) = pending.first() {
        (entry.run_id.as_str(), Some(entry.ahead))
    } else {
        return;
    };
    match sessions.route_lookup(run_id) {
        Some(bound) if bound != conv => return,
        Some(_) => {}
        None => sessions.bind_run(run_id, conv, Some(key)),
    }
    if let Some(ahead) = ahead {
        if current.as_deref() != Some(run_id) || selection.recovery_epoch.is_some() {
            chat.active_run_id.set(Some(run_id.to_string()));
            chat.phase.set(ChatPhase::Queued { ahead });
        } else {
            chat.mark_queued(run_id, ahead);
        }
    } else {
        chat.start_assistant_message(run_id);
        chat.mark_admitted(run_id);
    }
}

#[component]
#[must_use]
pub fn ChatSidebar() -> impl IntoView {
    let dashboard = expect_context::<DashboardState>();
    let chat = expect_context::<ChatState>();
    let session_map = expect_context::<SessionMap>();
    // Workspace pane state — used to reset the tool-detail view and evict
    // captured tool payloads whenever the chat session changes (switch /
    // new / delete). `Option` + `Copy` so it can be captured into every
    // session-gesture closure without panicking if the pane isn't mounted.
    let workspace = use_context::<WorkspaceState>();
    let i18n = use_i18n();
    // Router handle for the Aleph Hub launcher in the advanced-features zone.
    let navigate = use_navigate();

    let agents = RwSignal::new(Vec::<AgentEntry>::new());
    let sessions = RwSignal::new(Vec::<SessionEntry>::new());
    let is_loading = RwSignal::new(false);
    // Which agent is selected in the dropdown (synced with chat.agent_id)
    // Sidebar remounts after a connection loss; the active conversation owns selection.
    let selected_agent = RwSignal::new(chat.agent_id.get_untracked());
    // Agent picker popover visibility — closes on mouse-leave to match the
    // model picker / project menu affordances (see model_picker.rs).
    let agent_picker_open = RwSignal::new(false);
    // Team compose popover visibility
    let show_compose = RwSignal::new(false);

    // Session action states (edit/delete/menu — mutually exclusive)
    let editing_key = RwSignal::new(Option::<String>::None);
    let deleting_key = RwSignal::new(Option::<String>::None);
    let edit_text = RwSignal::new(String::new());
    let menu_open_key = RwSignal::new(Option::<String>::None);
    let is_saving = RwSignal::new(false);
    let edit_input_ref = NodeRef::<leptos::html::Input>::new();

    // Group-chat row action state — SEPARATE from session-row signals so the
    // single-chat state machine stays untouched. Keyed by team id.
    let group_editing_id = RwSignal::new(Option::<String>::None);
    let group_deleting_id = RwSignal::new(Option::<String>::None);
    let group_edit_text = RwSignal::new(String::new());
    let group_menu_id = RwSignal::new(Option::<String>::None);
    // Team ids that spoke while the user was looking somewhere else. The chat
    // view projects `team.<id>.message` only for the ACTIVE team (otherwise a
    // background group's bubbles land in whatever conversation is open), so
    // without this marker a group talking in the background is completely
    // invisible until the user happens to click it.
    let unread_groups: RwSignal<std::collections::HashSet<String>> =
        RwSignal::new(std::collections::HashSet::new());

    // Client-side session filter (R4 pure I/O — no backend search).
    let search_query = RwSignal::new(String::new());

    // The group list follows the selected agent independently of the session
    // list; switching agents need not reload every conversation.
    let groups = LocalResource::new(move || {
        let agent = selected_agent.get();
        let connected = dashboard.is_connected.get();
        let epoch = dashboard.connection_epoch.get();
        async move {
            let agent = agent.filter(|_| connected)?;
            match TeamsApi::agent_teams(&dashboard, &agent).await {
                Ok(teams) => Some((agent, epoch, teams)),
                Err(error) => {
                    web_sys::console::warn_1(
                        &format!("Failed to list agent teams: {error}").into(),
                    );
                    None
                }
            }
        }
    });
    // Collapsible state for the group section (default: expanded).
    let groups_expanded = RwSignal::new(true);

    // Reusable closure: fetch both agents and sessions from the backend.
    let reload_data = Arc::new(move |dash: DashboardState| {
        is_loading.set(true);
        leptos::task::spawn_local(async move {
            // Fetch agents
            match dash.rpc_call("agents.list", serde_json::json!({})).await {
                Ok(result) => {
                    if let Some(arr) = result.get("agents") {
                        if let Ok(list) = serde_json::from_value::<Vec<AgentEntry>>(arr.clone()) {
                            // Auto-select default agent if none selected.
                            // Routing through SessionMap.activate opens the
                            // first tab — Cmd+1 will focus it.
                            // Bail if the component was disposed while the
                            // request was in flight (cold-start remount race):
                            // `selected_agent` is owned by this component, so a
                            // plain `get_untracked` panics on a disposed signal.
                            // `try_*` + early return turns the late async task
                            // into a no-op instead.
                            let Some(sel) = selected_agent.try_get_untracked() else {
                                return;
                            };
                            if sel.is_none() {
                                let default_id = list
                                    .iter()
                                    .find(|a| a.is_default)
                                    .or(list.first())
                                    .map(|a| a.id.clone());
                                if let Some(id) = default_id {
                                    selected_agent.set(Some(id.clone()));
                                    session_map.start_new(
                                        chat,
                                        &id,
                                        t_string!(i18n, chat.new_chat).to_string(),
                                    );
                                }
                            }
                            agents.set(list);
                        }
                    }
                }
                Err(e) => {
                    web_sys::console::error_1(&format!("Failed to list agents: {e}").into());
                }
            }

            // Fetch sessions
            match dash.rpc_call("sessions.list", serde_json::json!({})).await {
                Ok(result) => {
                    if let Some(arr) = result.get("sessions") {
                        if let Ok(list) = serde_json::from_value::<Vec<SessionEntry>>(arr.clone()) {
                            sessions.set(list);
                        }
                    }
                }
                Err(e) => {
                    web_sys::console::error_1(&format!("Failed to list sessions: {e}").into());
                }
            }

            // The running-set seed used to be taken here as well. It was a
            // third round trip to `gateway.metrics.run_concurrency` per
            // reconnect and a fourth on every `run.session_updated` — and a
            // no-op on all of them but the first, because `seed_server_running`
            // only applies while no live frame has advanced the baseline. The
            // one place that both needs the answer and acts on it
            // (`state::reattach`) now takes it once.

            is_loading.set(false);
        });
    });

    // Fetch data on mount, and again on every (re)connect.
    let dash = dashboard;
    let reload_for_mount = reload_data.clone();
    Effect::new(move || {
        // Tracked for the dependency, not for the value: `connection_epoch`
        // ticks once per successful handshake, so this effect re-runs even for
        // a socket that was replaced without `is_connected` visibly flipping.
        let _epoch = dash.connection_epoch.get();
        if dash.is_connected.get() {
            // The list reload only. Re-basing the running-set sequence,
            // settling routes the server no longer confirms and re-joining the
            // turn it still does are one repair against one snapshot, and they
            // live at the app root (`state::reattach`) so the phone — which
            // never mounts this component — inherits them too.
            reload_for_mount(dash);
        }
    });

    // M1: keep open tab labels in sync with backend-assigned session topics.
    // When the session list reloads (topic generated after the first exchange,
    // or a rename via `sessions.set_topic`), mirror each session's topic onto
    // its open tab so the strip shows the conversation subject instead of the
    // raw session_key / "New conversation". Reads only `sessions`; `conv_for_session_key`
    // and `set_label` are untracked writes, so there is no reactive loop.
    Effect::new(move || {
        for s in &sessions.get() {
            if let (Some(topic), Some(conv)) =
                (s.topic.as_deref(), session_map.conv_for_session_key(&s.key))
            {
                session_map.set_label(conv, topic);
            }
        }
    });

    // Subscribe to session_updated events so the list refreshes automatically.
    // Frames carrying an `origin_channel` mean another surface (Telegram,
    // Slack, …) touched the session: if it's the one currently open and no
    // local run is in flight, re-hydrate the transcript so the Panel mirrors
    // the channel conversation live. Panel-originated runs publish no origin
    // and never trigger a self-refresh (no clobbering of streaming state).
    let reload_for_event = reload_data.clone();
    let sub_dash = dashboard;
    // Keep the composer pills honest against the store: the model's
    // `session_set_mode` (or a patch from another surface) emits
    // `run.session_updated` → `reload_for_event` refreshes `sessions` → this
    // effect writes the refreshed per-session overrides back into the signals
    // the pills and the right-rail mode dispatch read. A local pick is not
    // clobbered: the pill's own `sessions.patch` write triggers the same
    // refresh, which round-trips the just-picked value.
    Effect::new(move |_| {
        let list = sessions.get();
        let Some(key) = chat.session_key.get_untracked() else {
            return;
        };
        let Some(row) = list.iter().find(|s| s.key == key) else {
            return;
        };
        let knobs = row.knobs();
        if chat.session_knobs() != knobs {
            chat.apply_session_knobs(knobs);
        }
    });

    let subscription_id = dashboard.subscribe_events(move |event| {
        if event.topic == "team.changed" {
            groups.refetch();
            return;
        }
        // A background group spoke — badge its row. Scoped the same way the
        // chat view scopes its projection, so the team you are already reading
        // never marks itself unread.
        if let Some((team_id, TeamTopicKind::Message)) = parse_team_topic(&event.topic) {
            if chat.team_id.get_untracked().as_deref() != Some(team_id) {
                let id = team_id.to_string();
                unread_groups.update(|s| {
                    s.insert(id);
                });
            }
            return;
        }
        if event.topic != "run.session_updated" {
            return;
        }
        reload_for_event(sub_dash);

        let origin = event
            .data
            .get("origin_channel")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let origin_run = event.data.get("origin_run_id").and_then(|v| v.as_str());
        if !session_update_needs_rehydrate(origin, origin_run, crate::api::chat::is_own_run) {
            return;
        }
        let Some(sk) = event.data.get("session_key").and_then(|v| v.as_str()) else {
            return;
        };
        if chat.session_key.get_untracked().as_deref() != Some(sk) {
            return;
        }
        // "Is this session running?" is asked here, by the sidebar dot, and by
        // the active-run counter — and it must be the SAME answer. This one
        // used to read the client-side per-conversation refcount while the
        // other two read the server-authoritative set, which is a second
        // source of truth for one fact and, worse, a leaky one: the refcount
        // is decremented only by `run_complete` / `run_error`, so a bind whose
        // terminal frame never arrives (the run ended between
        // `hydrate_and_follow`'s fetch and its bind, a socket drop, a core
        // restart) pins it above zero and suppresses re-hydration for this
        // conversation **permanently**. The server's set has no such failure
        // mode: it is re-seeded on every reconnect and reconciled against.
        if session_map.is_running_session_key(sk) {
            return;
        }
        leptos::task::spawn_local(
            hydrate_and_follow(
                sub_dash,
                chat,
                workspace,
                session_map,
                HistorySelection::capture(sub_dash, chat, session_map, None),
                i18n.get_locale_untracked(),
            )
            .map(|_| ()),
        );
    });

    // Ask the Gateway to push stream.session_updated events to this client.
    let dash_for_topic = dashboard;
    leptos::task::spawn_local(async move {
        // No local wait for the socket: `rpc_call` parks the request itself
        // until the handshake is done (see `DashboardState::rpc_call`). The
        // 50×100 ms poll that used to live here was one of five hand-rolled
        // answers to that question, and the shortest — it gave up after 5 s and
        // subscribed anyway, which is the failure it was written to prevent.

        // Run lifecycle topics drive the per-session running dot;
        // team.changed drives live group-chat name refresh after async auto-naming.
        for topic in [
            "stream.run_accepted",
            "stream.run_complete",
            "stream.run_error",
            "team.changed",
        ] {
            if let Err(e) = dash_for_topic.subscribe_topic(topic).await {
                web_sys::console::error_1(&format!("Failed to subscribe to {topic}: {e}").into());
            }
        }
    });

    // Cleanup: unsubscribe event handler when the component unmounts.
    let dash_for_cleanup = dashboard;
    on_cleanup(move || {
        dash_for_cleanup.unsubscribe_events(subscription_id);
    });

    // Select a session and load its history.
    let on_select_session = move |key: String, agent_id: String| {
        let dash = dashboard;
        let current = chat.session_key.get_untracked();
        if current.as_deref() == Some(&key) {
            return;
        }
        // Switch tabs first: this snapshots the outgoing conversation and
        // restores the incoming one, so the draft, the prompt queue and the
        // live `active_run_id` all come back with it. The session map clears
        // the group context without wiping the restored conversation.
        // Reuse-or-open + activate + register, in one writer shared with the
        // project-room entry and the phone's history list. The label closure
        // only runs when a tab actually has to be opened: the session's topic
        // (M1), falling back to the raw key while the backend has not assigned
        // one yet.
        session_map.adopt_session(chat, &agent_id, &key, || {
            sessions
                .get_untracked()
                .iter()
                .find(|s| s.key == key)
                .and_then(|s| s.topic.clone())
                .unwrap_or_else(|| key.clone())
        });

        if let Some(ws) = workspace {
            ws.reset();
        }
        selected_agent.set(Some(agent_id));
        chat.session_key.set(Some(key.clone()));

        // Restore the session's persisted project folder (G3) so the composer
        // keeps running inside it and the project pill reflects it. Set the
        // signals directly rather than via `set_active_project`, which would
        // clear the session we're about to load. `None` reverts to the default
        // workspace.
        let restored_root = sessions
            .get_untracked()
            .iter()
            .find(|s| s.key == key)
            .and_then(|s| s.project_root.clone());
        let restored_name = restored_root.as_deref().map(|p| {
            p.trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(p)
                .to_string()
        });
        chat.active_project_root.set(restored_root);
        chat.active_project_name.set(restored_name);

        // Same treatment for the session's dials: the server's stored values are
        // authoritative because the run loop resolves the STORED ones every
        // turn, so a pill showing anything else — a stale snapshot value, or
        // "follow global" after a blanket clear — would under-report what is
        // actually being enforced. Set the signals directly from what the
        // session list reports; going through a picker's `select` would
        // re-issue a `sessions.patch` write on every selection.
        //
        // A row we cannot find leaves the dials at their defaults, which is
        // also what `clear_session` just set them to — the same answer the
        // surface gave before any of them existed.
        chat.apply_session_knobs(
            sessions
                .get_untracked()
                .iter()
                .find(|s| s.key == key)
                .map(SessionRowKnobs::knobs)
                .unwrap_or_default(),
        );

        // A conversation that is already open keeps a background `ChatState`
        // which the global dispatcher feeds the entire time it is backgrounded,
        // so what `activate` just restored is at least as fresh as the server's
        // history — and strictly fresher while a run is still streaming, since
        // those rows are not persisted until it completes. Hydrating anyway
        // replaced a live transcript with an empty one: the message list went
        // blank while the composer correctly still showed Stop. Load history
        // only when there is nothing to preserve, i.e. a conversation being
        // opened here for the first time.
        if chat.messages.with_untracked(Vec::is_empty) {
            leptos::task::spawn_local(
                hydrate_and_follow(
                    dash,
                    chat,
                    workspace,
                    session_map,
                    HistorySelection::capture(dash, chat, session_map, None),
                    i18n.get_locale_untracked(),
                )
                .map(|_| ()),
            );
        }
    };

    // Enter team chat mode: fetch detail, build roster, replay history.
    // The team.* subscription and its Gateway topic are already established
    // permanently in ChatView (view.rs) — no double-subscribe needed here.
    let on_open_group = move |team_id: String| {
        let dash = dashboard;
        // Opening the group IS reading it — drop the badge up front so the
        // marker never outlives the reason for it (the async hydrate below can
        // fail; the user still opened the room).
        unread_groups.update(|s| {
            s.remove(&team_id);
        });
        // Snapshot the roster source BEFORE the suspension point. `agents` is
        // owned by this component, and reading a component-owned signal after
        // an `.await` is the disposed-read shape `disposed_reads` rejects —
        // the previous inline version read it post-await behind `try_`.
        let known_agents = agents.try_get_untracked();
        leptos::task::spawn_local(async move {
            enter_team_chat(dash, chat, session_map, known_agents, team_id).await;
        });
    };

    // New conversation: open a new ConvId under the selected agent and activate it (new tab),
    // without clearing / replacing the currently running conversation. session_key=None -> first send triggers a new epoch.
    let on_new_chat = move |_: web_sys::MouseEvent| {
        if let Some(agent_id) = selected_agent.get_untracked() {
            session_map.start_new(chat, &agent_id, t_string!(i18n, chat.new_chat).to_string());

            if let Some(ws) = workspace {
                ws.reset();
            }
            // activate already restored the singleton to empty state; explicit clear ensures cleanliness.
            chat.clear_session();
            chat.agent_id.set(Some(agent_id));
        }
    };

    // --- Session action helpers ---

    let clear_action_states = move || {
        editing_key.set(None);
        deleting_key.set(None);
        menu_open_key.set(None);
        edit_text.set(String::new());
    };

    let reload_for_rename = reload_data.clone();
    let do_rename = Arc::new(move |session_key: String, topic: String| {
        if is_saving.get_untracked() {
            return;
        }
        let topic = topic.trim().to_string();
        if topic.is_empty() {
            editing_key.set(None);
            edit_text.set(String::new());
            return;
        }
        is_saving.set(true);
        let dash = dashboard;
        let reload = reload_for_rename.clone();
        leptos::task::spawn_local(async move {
            let params = serde_json::json!({
                "session_key": session_key,
                "topic": topic,
            });
            match dash.rpc_call("sessions.set_topic", params).await {
                Ok(_) => {
                    reload(dash);
                }
                Err(e) => {
                    web_sys::console::error_1(&format!("Failed to rename session: {e}").into());
                }
            }
            is_saving.set(false);
            editing_key.set(None);
            edit_text.set(String::new());
        });
    });

    let reload_for_delete = reload_data.clone();
    let do_delete = Arc::new(move |session_key: String| {
        if is_saving.get_untracked() {
            return;
        }
        is_saving.set(true);
        let dash = dashboard;
        let reload = reload_for_delete.clone();
        leptos::task::spawn_local(async move {
            let params = serde_json::json!({
                "session_key": session_key,
            });
            match dash.rpc_call("sessions.delete", params).await {
                Ok(_) => {
                    // If deleting the active session, clear it.
                    //
                    // `try_get_untracked` past every `.await` in this file: the
                    // sidebar unmounts with the phone history drawer, and a
                    // plain read of a disposed signal panics the whole panel.
                    // `ChatState` is root-owned (`app.rs` provides it), so this
                    // particular `None` arm is unreachable today — the rule is
                    // kept uniform so the guard in `disposed_reads` needs no
                    // allowlist to rot, and so scoping `ChatState` per-tab later
                    // cannot reintroduce the crash silently. `.flatten()` leaves
                    // the comparison and the control flow byte-identical.
                    if chat.session_key.try_get_untracked().flatten().as_deref()
                        == Some(&session_key)
                    {
                        chat.clear_session();
                        if let Some(ws) = workspace {
                            ws.reset();
                        }
                    }
                    reload(dash);
                }
                Err(e) => {
                    web_sys::console::error_1(&format!("Failed to delete session: {e}").into());
                }
            }
            is_saving.set(false);
            deleting_key.set(None);
        });
    });

    let do_rename_group = Arc::new(move |team_id: String, name: String| {
        if is_saving.get_untracked() {
            return;
        }
        let name = name.trim().to_string();
        if name.is_empty() {
            group_editing_id.set(None);
            group_edit_text.set(String::new());
            return;
        }
        is_saving.set(true);
        let dash = dashboard;
        leptos::task::spawn_local(async move {
            if let Err(e) = TeamsApi::rename(&dash, &team_id, &name).await {
                web_sys::console::error_1(&format!("Failed to rename team: {e}").into());
            } else {
                groups.refetch();
            }
            is_saving.set(false);
            group_editing_id.set(None);
            group_edit_text.set(String::new());
        });
    });

    let do_delete_group = Arc::new(move |team_id: String| {
        if is_saving.get_untracked() {
            return;
        }
        is_saving.set(true);
        let dash = dashboard;
        leptos::task::spawn_local(async move {
            if let Err(e) = TeamsApi::disband(&dash, &team_id).await {
                web_sys::console::error_1(&format!("Failed to delete team: {e}").into());
            } else {
                // Root-owned like `session_key` above; uniform rule.
                if chat.team_id.try_get_untracked().flatten().as_deref() == Some(&team_id) {
                    chat.clear_session();
                }
                groups.refetch();
            }
            is_saving.set(false);
            group_deleting_id.set(None);
        });
    });

    // Auto-focus edit input when entering edit mode. Both the session-row and
    // group-row edit inputs share `edit_input_ref` (only one row edits at a
    // time), so focus/select on EITHER signal turning Some is correct.
    Effect::new(move || {
        let _key = editing_key.get();
        let _g_key = group_editing_id.get();
        if _key.is_some() || _g_key.is_some() {
            leptos::task::spawn_local(async move {
                gloo_timers::future::TimeoutFuture::new(10).await;
                if let Some(el) = edit_input_ref.get() {
                    let input: &HtmlInputElement = &el;
                    let _ = input.focus();
                    input.select();
                }
            });
        }
    });

    // Auto-dismiss delete confirmation after 5 seconds
    Effect::new(move || {
        let key = deleting_key.get();
        if let Some(k) = key {
            leptos::task::spawn_local(async move {
                gloo_timers::future::TimeoutFuture::new(5000).await;
                // Component-owned signal + a 5 s timer: closing the drawer
                // inside that window is the ordinary case, not the edge case.
                if deleting_key.try_get_untracked().flatten().as_deref() == Some(&k) {
                    deleting_key.set(None);
                }
            });
        }
    });

    // Auto-dismiss group delete confirmation after 5 seconds (session parity).
    Effect::new(move || {
        let key = group_deleting_id.get();
        if let Some(k) = key {
            leptos::task::spawn_local(async move {
                gloo_timers::future::TimeoutFuture::new(5000).await;
                // Same 5 s window as the session row above.
                if group_deleting_id.try_get_untracked().flatten().as_deref() == Some(&k) {
                    group_deleting_id.set(None);
                }
            });
        }
    });

    view! {
        <div class="flex flex-col h-full">
            // Top action area
            <div class="px-2.5 py-2 space-y-1.5">
                // ── Quick navigation ────────────────────────────────────
                // Keep routes and compose behavior; only the presentation changes.
                <div class="flex flex-col gap-0.5">
                    <button
                        class="nav-tile w-full inline-flex items-center gap-2.5 px-2.5 py-1.5 rounded-lg text-nav"
                        title=move || t_string!(i18n, chat.team_chat).to_string()
                        on:click=move |_| show_compose.set(true)
                    >
                        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                            <path d="M16 20v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M22 20v-2a4 4 0 0 0-3-3.87M16 3.13a4 4 0 0 1 0 7.75"/>
                        </svg>
                        {t!(i18n, chat.team_chat)}
                    </button>
                    // Was `disabled=true` with a "coming soon" badge from
                    // 2026-06-22 (fbbe7be0b) — true when written, and a lie from
                    // the day project rooms shipped (P2, 2026-08-06) until this
                    // was noticed in a browser on 2026-08-26. Nothing could see
                    // it: `aleph-panel --lib` mounts `ProjectsView` directly,
                    // and the room QA fixture asserts over RPCs. Neither one
                    // asks the only question a user asks — "how do I get there".
                    //
                    // `/projects` had worked the whole time; the composer's
                    // 「进入项目工作」 pill is NOT a second door to it (it swaps
                    // the CHAT to the room's session and stays on `/`), so this
                    // button was the sole in-app route to the Kanban / workspace
                    // / memory tabs, and it was bolted shut.
                    <button
                        class="nav-tile w-full inline-flex items-center gap-2.5 px-2.5 py-1.5 rounded-lg text-nav"
                        title=move || t_string!(i18n, chat.project_management).to_string()
                        on:click={
                            let navigate = navigate.clone();
                            move |_| navigate("/projects", Default::default())
                        }
                    >
                        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                            <path d="M3 7a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>
                        </svg>
                        {t!(i18n, chat.project_management)}
                    </button>
                    <button
                        class="nav-tile w-full inline-flex items-center gap-2.5 px-2.5 py-1.5 rounded-lg text-nav"
                        title=move || t_string!(i18n, nav.extensions).to_string()
                        on:click={
                            let navigate = navigate.clone();
                            move |_| navigate("/extensions", Default::default())
                        }
                    >
                        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                            <path d="M7 3h3a2 2 0 0 0 4 0h3a2 2 0 0 1 2 2v4a2 2 0 0 0 0 4v6a2 2 0 0 1-2 2h-3a2 2 0 0 0-4 0H7a2 2 0 0 1-2-2v-6a2 2 0 0 0 0-4V5a2 2 0 0 1 2-2z"/>
                        </svg>
                        {t!(i18n, nav.extensions)}
                    </button>
                </div>

                // Click-outside catcher: while the team compose popover is open,
                // this transparent full-screen layer (z-40) collapses it on any
                // click elsewhere — including the trigger button above, which
                // gives toggle-to-close for free. The popover sits at z-50, above
                // this catcher, so it stays interactive. Mirrors the session ⋯
                // menu dismiss pattern below.
                <Show when=move || show_compose.get()>
                    <div
                        class="fixed inset-0 z-40"
                        on:click=move |_| show_compose.set(false)
                    />
                </Show>
                // Team compose popover — pops up right below the advanced zone
                <Show when=move || show_compose.get()>
                    <crate::views::chat::team_compose::TeamCompose
                        on_close=Callback::new(move |()| show_compose.set(false))
                    />
                </Show>

                // Whitespace separates quick navigation from the agent controls.

                // ── Normal chat: agent picker + new chat ────────────────
                <div class="flex items-center gap-2">
                    // Agent picker — custom popover that closes on mouse-leave,
                    // mirroring the model picker / section switcher affordances
                    // (see model_picker.rs / nav_menu.rs). Replaces the former
                    // native <select> so its dismissal matches the rest of the
                    // composer/sidebar pickers.
                    <div class="relative flex-1 min-w-0">
                        <button
                            type="button"
                            class="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg bg-surface-sunken \
                                   text-nav text-text-primary hover:bg-surface-raised \
                                   focus:outline-none focus-visible:ring-2 focus-visible:ring-primary/40 transition-colors"
                            on:click=move |_| agent_picker_open.update(|v| *v = !*v)
                        >
                            <span class="flex-1 min-w-0 truncate text-left">
                                {move || {
                                    let sel = selected_agent.get();
                                    let list = agents.get();
                                    match sel.as_deref() {
                                        Some(id) => list
                                            .iter()
                                            .find(|a| a.id == id)
                                            .map(|a| a.name.clone().unwrap_or_else(|| a.id.clone()))
                                            .unwrap_or_else(|| id.to_string()),
                                        None => "—".to_string(),
                                    }
                                }}
                            </span>
                            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor"
                                 stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"
                                 class=move || {
                                     if agent_picker_open.get() {
                                         "flex-shrink-0 text-text-tertiary rotate-180 transition-transform"
                                     } else {
                                         "flex-shrink-0 text-text-tertiary transition-transform"
                                     }
                                 }
                            >
                                <polyline points="18 15 12 9 6 15" />
                            </svg>
                        </button>

                        <Show when=move || agent_picker_open.get()>
                            // Anchored to the sidebar's top action area, so the
                            // picker opens DOWNWARD (`top-full` + `mt-2`). `max-h-[60vh]`
                            // caps it to the viewport and `overflow-y-auto` scrolls the
                            // overflow, so a long agent list never runs off the window.
                            <div class="glass animate-pop-in absolute top-full left-0 right-0 mt-2 z-50 \
                                        max-h-[60vh] overflow-y-auto rounded-xl border border-border \
                                        bg-surface-overlay/85 shadow-xl p-1.5 space-y-0.5"
                                on:mouseleave=move |_| agent_picker_open.set(false)>
                                {move || {
                                    let sel = selected_agent.get();
                                    agents
                                        .get()
                                        .into_iter()
                                        .map(|agent| {
                                            let id = agent.id.clone();
                                            let id_for_click = id.clone();
                                            let name = agent
                                                .name
                                                .clone()
                                                .unwrap_or_else(|| agent.id.clone());
                                            let emoji = agent.emoji.clone().unwrap_or_default();
                                            let is_selected = sel.as_deref() == Some(&id);
                                            view! {
                                                <button
                                                    type="button"
                                                    class=move || {
                                                        let base = "w-full flex items-center gap-2 px-3 py-2 \
                                                                    rounded-lg text-sm text-left";
                                                        if is_selected {
                                                            format!("{base} nav-tile-active")
                                                        } else {
                                                            format!("{base} nav-tile")
                                                        }
                                                    }
                                                    // Switch to that agent's tab. Don't clear the session:
                                                    // SessionMap.activate restores the tab's snapshot so the
                                                    // user resumes where they left off. The workspace pane is
                                                    // global — drop its stale tool-detail on switch.
                                                    on:click=move |_| {
                                                        let val = id_for_click.clone();
                                                        agent_picker_open.set(false);
                                                        if val.is_empty() {
                                                            return;
                                                        }
                                                        selected_agent.set(Some(val.clone()));
                                                        session_map.start_new(
                                                            chat,
                                                            &val,
                                                            t_string!(i18n, chat.new_chat).to_string(),
                                                        );

                                                        if let Some(ws) = workspace {
                                                            ws.reset();
                                                        }
                                                    }
                                                >
                                                    <span class="text-base">{emoji}</span>
                                                    <span class="flex-1 min-w-0 truncate">{name}</span>
                                                    {is_selected.then(|| view! {
                                                        <svg width="14" height="14" viewBox="0 0 24 24" fill="none"
                                                             stroke="currentColor" stroke-width="3"
                                                             stroke-linecap="round" stroke-linejoin="round"
                                                             class="flex-shrink-0 text-primary">
                                                            <polyline points="20 6 9 17 4 12" />
                                                        </svg>
                                                    })}
                                                </button>
                                            }
                                        })
                                        .collect::<Vec<_>>()
                                }}
                            </div>
                        </Show>
                    </div>
                    <button
                        class="w-9 h-9 shrink-0 flex items-center justify-center rounded-lg bg-primary text-white hover:bg-primary/90 transition-colors"
                        title=move || t_string!(i18n, chat.new).to_string()
                        aria-label=move || t_string!(i18n, chat.new).to_string()
                        on:click=on_new_chat
                    >
                        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                            <line x1="12" y1="5" x2="12" y2="19" />
                            <line x1="5" y1="12" x2="19" y2="12" />
                        </svg>
                    </button>
                </div>

                // Search — client-side filter over the session list.
                <div class="flex items-center gap-2 px-2.5 py-1.5 rounded-lg bg-surface-sunken text-nav focus-within:ring-2 focus-within:ring-primary/40">
                    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor"
                         stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="text-text-tertiary flex-shrink-0">
                        <circle cx="11" cy="11" r="8" />
                        <line x1="21" y1="21" x2="16.65" y2="16.65" />
                    </svg>
                    <input
                        type="text"
                        class="flex-1 min-w-0 bg-transparent outline-none text-text-primary placeholder:text-text-tertiary"
                        placeholder=move || t_string!(i18n, chat.search_placeholder).to_string()
                        prop:value=move || search_query.get()
                        on:input=move |ev| search_query.set(event_target_value(&ev))
                    />
                </div>
            </div>

            // Click-outside overlay for session dropdown menu
            {move || {
                if menu_open_key.get().is_some() {
                    view! { <div class="fixed inset-0 z-40" on:click=move |_| menu_open_key.set(None) /> }.into_any()
                } else {
                    view! { <span /> }.into_any()
                }
            }}

            // Click-outside overlay for group dropdown menu
            {move || {
                if group_menu_id.get().is_some() {
                    view! { <div class="fixed inset-0 z-40" on:click=move |_| group_menu_id.set(None) /> }.into_any()
                } else {
                    view! { <span /> }.into_any()
                }
            }}

            // Session list + group section (single scroll container)
            <div class="flex-1 overflow-y-auto px-2.5 py-1.5 space-y-0.5 min-h-0">

                // ── Group Chat collapsible section ────────────────────
                {move || {
                    // Only show active teams; disbanded ones disappear immediately.
                    // Newest activity first: most recent message timestamp, falling
                    // back to team creation time when the team has no transcript yet.
                    let selected = selected_agent.get();
                    let epoch = dashboard.connection_epoch.get();
                    let Some((_, _, teams)) = groups.get().flatten().filter(|(agent, loaded_epoch, _)| {
                        dashboard.is_connected.get()
                            && selected.as_deref() == Some(agent.as_str())
                            && *loaded_epoch == epoch
                    }) else {
                        return view! { <span /> }.into_any();
                    };
                    let mut group_list: Vec<_> = teams.into_iter().filter(|g| g.status == "active").collect();
                    group_list.sort_by_key(|g| std::cmp::Reverse(g.last_message_at.unwrap_or(g.created_at)));
                    if group_list.is_empty() {
                        return view! { <span /> }.into_any();
                    }
                    let count = group_list.len();
                    // Read action states here to track reactivity for the whole section.
                    let _g_editing = group_editing_id.get();
                    let _g_deleting = group_deleting_id.get();
                    let _g_menu = group_menu_id.get();
                    let do_rename_group = do_rename_group.clone();
                    let do_delete_group = do_delete_group.clone();
                    let is_expanded = groups_expanded.get();
                    view! {
                        <div class="mb-1">
                            // Section header with chevron toggle
                            <button
                                class="w-full flex items-center gap-1 px-1 py-1 text-[11px]
                                       font-semibold text-text-tertiary hover:text-text-primary
                                       transition-colors select-none"
                                on:click=move |_| groups_expanded.update(|e| *e = !*e)
                            >
                                <span class="transition-transform"
                                    style=move || if groups_expanded.get() { "" } else { "transform: rotate(-90deg); display: inline-block;" }
                                >
                                    "▾"
                                </span>
                                {t!(i18n, chat.group_chats_count, count = move || count)}
                            </button>
                            // Group rows (shown only when expanded) — plain if/else, no <Show>,
                            // so the inner iterator closure stays in the outer reactive block.
                            {if is_expanded {
                                let rows = group_list.into_iter().map(move |group| {
                                    let group_id = group.id.clone();
                                    let group_name = group.name.clone();
                                    let last_msg = group.last_message.clone();
                                    let previews = group.members_preview.clone();
                                    let is_g_editing = _g_editing.as_deref() == Some(&group_id);
                                    let is_g_deleting = _g_deleting.as_deref() == Some(&group_id);
                                    let is_g_menu = _g_menu.as_deref() == Some(&group_id);
                                    let do_rename_group = do_rename_group.clone();
                                    let do_delete_group = do_delete_group.clone();

                                    if is_g_editing {
                                        let id_save = group_id.clone();
                                        let id_blur = group_id.clone();
                                        let r_key = do_rename_group.clone();
                                        let r_blur = do_rename_group;
                                        view! {
                                            <div class="w-full px-3 py-2 rounded-lg bg-surface-sunken border border-primary/40">
                                                <input
                                                    node_ref=edit_input_ref
                                                    class="w-full bg-transparent text-xs text-text-primary outline-none disabled:opacity-50"
                                                    prop:value=move || group_edit_text.get()
                                                    prop:disabled=move || is_saving.get()
                                                    maxlength=100
                                                    on:input=move |ev| group_edit_text.set(event_target_value(&ev))
                                                    on:keydown=move |ev: web_sys::KeyboardEvent| {
                                                        match ev.key().as_str() {
                                                            "Enter" => {
                                                                let t = group_edit_text.get_untracked();
                                                                if t.trim().is_empty() {
                                                                    group_editing_id.set(None);
                                                                    group_edit_text.set(String::new());
                                                                } else {
                                                                    r_key(id_save.clone(), t);
                                                                }
                                                            }
                                                            "Escape" => {
                                                                group_editing_id.set(None);
                                                                group_edit_text.set(String::new());
                                                            }
                                                            _ => {}
                                                        }
                                                    }
                                                    on:blur=move |_| {
                                                        let id = id_blur.clone();
                                                        let r = r_blur.clone();
                                                        leptos::task::spawn_local(async move {
                                                            gloo_timers::future::TimeoutFuture::new(100).await;
                                                            // Blur is very often the *last* thing that
                                                            // happens before this row goes away, so the
                                                            // 100 ms delay lands after disposal routinely.
                                                            let Some(cur) = group_editing_id.try_get_untracked()
                                                            else {
                                                                return;
                                                            };
                                                            if cur.as_deref() == Some(&id) {
                                                                let Some(t) = group_edit_text.try_get_untracked()
                                                                else {
                                                                    return;
                                                                };
                                                                if t.trim().is_empty() {
                                                                    group_editing_id.set(None);
                                                                    group_edit_text.set(String::new());
                                                                } else {
                                                                    r(id, t);
                                                                }
                                                            }
                                                        });
                                                    }
                                                />
                                            </div>
                                        }.into_any()
                                    } else if is_g_deleting {
                                        let id_del = group_id.clone();
                                        view! {
                                            <div class="w-full px-3 py-2 rounded-lg bg-red-500/10 border border-red-500/30 flex items-center justify-between text-xs">
                                                <span class="text-red-400 font-medium">{move || t_string!(i18n, common.confirm_dissolve).to_string()}</span>
                                                <div class="flex items-center gap-1.5">
                                                    <button
                                                        class="px-2 py-0.5 rounded bg-red-500 text-white text-[10px] font-medium hover:bg-red-600 transition-colors disabled:opacity-50"
                                                        prop:disabled=move || is_saving.get()
                                                        on:click=move |ev: web_sys::MouseEvent| {
                                                            ev.stop_propagation();
                                                            do_delete_group(id_del.clone());
                                                        }
                                                    >
                                                        {move || t_string!(i18n, common.confirm).to_string()}
                                                    </button>
                                                    <button
                                                        class="px-2 py-0.5 rounded bg-surface-sunken text-text-secondary text-[10px] hover:bg-surface-raised transition-colors"
                                                        on:click=move |ev: web_sys::MouseEvent| {
                                                            ev.stop_propagation();
                                                            group_deleting_id.set(None);
                                                        }
                                                    >
                                                        {move || t_string!(i18n, common.cancel).to_string()}
                                                    </button>
                                                </div>
                                            </div>
                                        }.into_any()
                                    } else {
                                        // Normal mode: avatar cluster + name + last_message + hover ⋯ menu
                                        let id_click = group_id.clone();
                                        let id_menu = group_id.clone();
                                        let id_edit = group_id.clone();
                                        let id_del_menu = group_id.clone();
                                        let name_for_edit = group_name.clone();
                                        view! {
                                            <div class="relative group">
                                                <button
                                                    class="w-full text-left px-2 py-1.5 rounded-lg text-sm nav-tile flex items-center gap-2"
                                                    on:click=move |_| on_open_group(id_click.clone())
                                                >
                                                    // Avatar cluster (overlapping discs, up to 3)
                                                    <div class="flex items-center flex-shrink-0">
                                                        {previews.iter().take(3).enumerate().map(|(i, mp)| {
                                                            let color = agent_color_for_id(&mp.id);
                                                            let glyph = mp.emoji.clone()
                                                                .filter(|e| !e.is_empty())
                                                                .or_else(|| mp.name.as_ref()
                                                                    .and_then(|n| n.chars().next())
                                                                    .map(|c| c.to_uppercase().to_string()))
                                                                .or_else(|| mp.id.chars().next()
                                                                    .map(|c| c.to_uppercase().to_string()))
                                                                .unwrap_or_else(|| "?".to_string());
                                                            let margin = if i == 0 { "" } else { "-ml-2" };
                                                            view! {
                                                                <span
                                                                    class=format!(
                                                                        "{margin} w-6 h-6 rounded-full flex items-center justify-center \
                                                                         text-[10px] font-bold text-white \
                                                                         ring-2 ring-surface-sunken"
                                                                    )
                                                                    style=format!("background-color: {color};")
                                                                >
                                                                    {glyph}
                                                                </span>
                                                            }
                                                        }).collect::<Vec<_>>()}
                                                    </div>
                                                    // Group name + last message
                                                    <div class="flex-1 min-w-0">
                                                        <div class="flex items-center gap-1.5 min-w-0">
                                                            <span class="truncate text-xs font-medium text-text-primary">
                                                                {group_name.clone()}
                                                            </span>
                                                            // Unread marker — this group spoke while
                                                            // the user was reading something else.
                                                            <Show when={
                                                                let id = group_id.clone();
                                                                move || unread_groups.with(|s| s.contains(&id))
                                                            }>
                                                                <span
                                                                    class="w-1.5 h-1.5 rounded-full bg-primary flex-shrink-0"
                                                                    title=move || t_string!(i18n, chat.team_unread).to_string()
                                                                ></span>
                                                            </Show>
                                                        </div>
                                                        {last_msg.clone().map(|m| view! {
                                                            <div class="truncate text-[10px] text-text-tertiary mt-0.5">
                                                                {m}
                                                            </div>
                                                        })}
                                                    </div>
                                                    // ⋯ button (visible on hover)
                                                    <button
                                                        class="opacity-0 group-hover:opacity-100 ml-1 px-1.5 py-0.5
                                                               rounded text-text-tertiary hover:text-text-primary
                                                               hover:bg-surface-raised transition-all text-xs flex-shrink-0"
                                                        on:click=move |ev: web_sys::MouseEvent| {
                                                            ev.stop_propagation();
                                                            let cur = group_menu_id.get_untracked();
                                                            if cur.as_deref() == Some(&id_menu) {
                                                                group_menu_id.set(None);
                                                            } else {
                                                                group_menu_id.set(Some(id_menu.clone()));
                                                            }
                                                        }
                                                    >"⋯"</button>
                                                </button>
                                                // Dropdown menu
                                                {if is_g_menu {
                                                    let name_e = name_for_edit.clone();
                                                    view! {
                                                        <div class="glass absolute right-0 top-full mt-1 z-50 min-w-[120px]
                                                                    bg-surface-overlay/85 border border-border rounded-lg shadow-xl
                                                                    py-1 text-xs">
                                                            <button
                                                                class="w-full text-left px-3 py-1.5 text-text-secondary
                                                                       hover:bg-surface-sunken hover:text-text-primary transition-colors"
                                                                on:click=move |ev: web_sys::MouseEvent| {
                                                                    ev.stop_propagation();
                                                                    group_menu_id.set(None);
                                                                    group_edit_text.set(name_e.clone());
                                                                    group_editing_id.set(Some(id_edit.clone()));
                                                                }
                                                            >{move || t_string!(i18n, chat.rename).to_string()}</button>
                                                            <button
                                                                class="w-full text-left px-3 py-1.5 text-red-400
                                                                       hover:bg-red-500/10 transition-colors"
                                                                on:click=move |ev: web_sys::MouseEvent| {
                                                                    ev.stop_propagation();
                                                                    group_menu_id.set(None);
                                                                    group_deleting_id.set(Some(id_del_menu.clone()));
                                                                }
                                                            >{move || t_string!(i18n, teams.disband).to_string()}</button>
                                                        </div>
                                                    }.into_any()
                                                } else {
                                                    view! { <span /> }.into_any()
                                                }}
                                            </div>
                                        }.into_any()
                                    }
                                }).collect::<Vec<_>>();
                                view! { <div class="space-y-0.5">{rows}</div> }.into_any()
                            } else {
                                view! { <span /> }.into_any()
                            }}
                        </div>
                    }.into_any()
                }}

                // ── Single-agent sessions ──────────────────────────
                {move || {
                    let session_list = sessions.get();
                    let sel_agent = selected_agent.get();
                    let _active_key = chat.session_key.get(); // track for reactivity
                    // Track action states for reactivity
                    let _editing = editing_key.get();
                    let _deleting = deleting_key.get();
                    let _menu = menu_open_key.get();

                    if is_loading.get() && session_list.is_empty() {
                        return view! {
                            <p class="text-xs text-text-tertiary px-3 py-4 text-center">
                                {move || t_string!(i18n, common.loading).to_string()}
                            </p>
                        }.into_any();
                    }

                    // Filter by selected agent AND the search query, sorted by
                    // updated_at desc. Empty query → behaves exactly as before.
                    let needle = search_query.get().trim().to_lowercase();
                    let mut filtered: Vec<SessionEntry> = session_list
                        .into_iter()
                        .filter(|s| sel_agent.as_deref() == Some(&s.agent_id))
                        .filter(|s| {
                            if needle.is_empty() {
                                true
                            } else {
                                let hay = s
                                    .topic
                                    .as_deref()
                                    .unwrap_or(&s.key)
                                    .to_lowercase();
                                hay.contains(&needle)
                            }
                        })
                        .collect();
                    filtered.sort_by_key(|s| std::cmp::Reverse(s.updated_at));

                    if filtered.is_empty() {
                        return view! {
                            <p class="text-xs text-text-tertiary px-3 py-4 text-center">
                                {move || t_string!(i18n, chat.no_conversations).to_string()}
                            </p>
                        }.into_any();
                    }

                    let on_select = on_select_session;
                    let do_rename = do_rename.clone();
                    let do_delete = do_delete.clone();
                    view! {
                        <div class="space-y-0.5">
                            {filtered
                                .into_iter()
                                .map(|session| {
                                    let key = session.key.clone();
                                    let session_agent_id = session.agent_id.clone();
                                    let is_active = {
                                        let key = key.clone();
                                        move || {
                                            chat.session_key.get().as_deref() == Some(&key)
                                        }
                                    };
                                    let sk_for_dot = session.key.clone();
                                    // Dot = pure server-authoritative: reads server_running only
                                    // (fed by RunningSetChanged; runs from any interface included).
                                    // See `SessionMap::is_running_session_key`.
                                    let is_running_row =
                                        move || session_map.is_running_session_key(&sk_for_dot);
                                    let label = session
                                        .topic
                                        .clone()
                                        .unwrap_or_else(|| t_string!(i18n, chat.new_chat).to_string());
                                    let subtitle = format_session_subtitle(&session);
                                    // Mode facet: only an explicit per-session
                                    // override earns a badge — follow-global
                                    // rows stay clean (the global default is
                                    // not a per-row fact worth repeating).
                                    let mode_badge = session.mode.clone();
                                    // The server's word about this row's newest
                                    // run. Absent on a clean one, and absent
                                    // entirely when the server did not answer —
                                    // never a green "fine" this client made up.
                                    let run_badge = run_badge(&session).map(|b| b.label(i18n));
                                    let do_rename = do_rename.clone();
                                    let do_delete = do_delete.clone();

                                    // Determine which mode this session row is in
                                    let is_editing = _editing.as_deref() == Some(&key);
                                    let is_deleting = _deleting.as_deref() == Some(&key);
                                    let is_menu_open = _menu.as_deref() == Some(&key);

                                    if is_editing {
                                        // --- Edit mode ---
                                        let key_for_save = key.clone();
                                        let key_for_save2 = key;
                                        let do_rename_keydown = do_rename.clone();
                                        let do_rename_blur = do_rename;
                                        view! {
                                            <div class="w-full px-3 py-2 rounded-lg bg-surface-sunken border border-primary/40">
                                                <input
                                                    node_ref=edit_input_ref
                                                    class="w-full bg-transparent text-xs text-text-primary outline-none disabled:opacity-50"
                                                    prop:value=move || edit_text.get()
                                                    prop:disabled=move || is_saving.get()
                                                    maxlength=100
                                                    on:input=move |ev| {
                                                        edit_text.set(event_target_value(&ev));
                                                    }
                                                    on:keydown=move |ev: web_sys::KeyboardEvent| {
                                                        let k = ev.key();
                                                        if k == "Enter" {
                                                            let text = edit_text.get_untracked();
                                                            if text.trim().is_empty() {
                                                                editing_key.set(None);
                                                                edit_text.set(String::new());
                                                            } else {
                                                                do_rename_keydown(key_for_save.clone(), text);
                                                            }
                                                        } else if k == "Escape" {
                                                            editing_key.set(None);
                                                            edit_text.set(String::new());
                                                        }
                                                    }
                                                    on:blur=move |_| {
                                                        // Small delay to allow Enter keydown to fire first
                                                        let key_c = key_for_save2.clone();
                                                        let do_rename_c = do_rename_blur.clone();
                                                        leptos::task::spawn_local(async move {
                                                            gloo_timers::future::TimeoutFuture::new(100).await;
                                                            // Same blur-then-unmount ordering as the group
                                                            // row above.
                                                            let Some(cur) = editing_key.try_get_untracked()
                                                            else {
                                                                return;
                                                            };
                                                            if cur.as_deref() == Some(&key_c) {
                                                                let Some(text) = edit_text.try_get_untracked()
                                                                else {
                                                                    return;
                                                                };
                                                                if text.trim().is_empty() {
                                                                    editing_key.set(None);
                                                                    edit_text.set(String::new());
                                                                } else {
                                                                    do_rename_c(key_c, text);
                                                                }
                                                            }
                                                        });
                                                    }
                                                />
                                            </div>
                                        }.into_any()
                                    } else if is_deleting {
                                        // --- Delete-confirm mode ---
                                        let key_for_del = key;
                                        view! {
                                            <div
                                                tabindex=0
                                                class="w-full px-3 py-2 rounded-lg bg-red-500/10 border border-red-500/30
                                                        flex items-center justify-between text-xs outline-none"
                                                on:keydown=move |ev: web_sys::KeyboardEvent| {
                                                    if ev.key() == "Escape" {
                                                        clear_action_states();
                                                    }
                                                }
                                            >
                                                <span class="text-red-400 font-medium">{move || t_string!(i18n, chat.confirm_delete).to_string()}</span>
                                                <div class="flex items-center gap-1.5">
                                                    <button
                                                        class="px-2 py-0.5 rounded bg-red-500 text-white text-[10px] font-medium
                                                               hover:bg-red-600 transition-colors disabled:opacity-50"
                                                        prop:disabled=move || is_saving.get()
                                                        on:click=move |ev: web_sys::MouseEvent| {
                                                            ev.stop_propagation();
                                                            do_delete(key_for_del.clone());
                                                        }
                                                    >
                                                        {move || t_string!(i18n, common.confirm).to_string()}
                                                    </button>
                                                    <button
                                                        class="px-2 py-0.5 rounded bg-surface-sunken text-text-secondary text-[10px]
                                                               hover:bg-surface-raised transition-colors"
                                                        on:click=move |ev: web_sys::MouseEvent| {
                                                            ev.stop_propagation();
                                                            clear_action_states();
                                                        }
                                                    >
                                                        {move || t_string!(i18n, common.cancel).to_string()}
                                                    </button>
                                                </div>
                                            </div>
                                        }.into_any()
                                    } else {
                                        // --- Normal mode ---
                                        let key_for_click = key.clone();
                                        let key_for_menu = key.clone();
                                        let key_for_edit = key.clone();
                                        let key_for_del_menu = key.clone();
                                        let label_for_edit = label.clone();
                                        view! {
                                            <div class="relative group">
                                                <button
                                                    class=move || format!(
                                                        "w-full text-left px-2.5 py-1 rounded-lg text-nav flex items-center justify-between {}",
                                                        if is_active() {
                                                            "nav-tile-active"
                                                        } else {
                                                            "nav-tile"
                                                        }
                                                    )
                                                    on:click=move |_| {
                                                        clear_action_states();
                                                        on_select(
                                                            key_for_click.clone(),
                                                            session_agent_id.clone(),
                                                        );
                                                    }
                                                >
                                                    <div class="flex-1 min-w-0">
                                                        <div class="flex items-center gap-1.5">
                                                            <Show when=is_running_row>
                                                                <span class="w-1.5 h-1.5 rounded-full bg-danger animate-pulse shrink-0 mr-1.5" />
                                                            </Show>
                                                            <div class="truncate font-medium text-xs">
                                                                {label}
                                                            </div>
                                                            {mode_badge.map(|m| view! {
                                                                <span class="shrink-0 px-1 py-px rounded border border-border
                                                                             text-[9px] font-mono text-text-tertiary uppercase">
                                                                    {m}
                                                                </span>
                                                            })}
                                                            {run_badge.map(|b| view! {
                                                                <span class="shrink-0 px-1 py-px rounded border border-warning/50
                                                                             text-[9px] text-warning">
                                                                    {b}
                                                                </span>
                                                            })}
                                                        </div>
                                                        <div class="truncate text-[10px] text-text-tertiary mt-0.5">
                                                            {subtitle}
                                                        </div>
                                                    </div>
                                                    // ⋯ button (visible on hover)
                                                    <button
                                                        class="opacity-0 group-hover:opacity-100 ml-1 px-1.5 py-0.5
                                                               rounded text-text-tertiary hover:text-text-primary
                                                               hover:bg-surface-raised transition-all text-xs flex-shrink-0"
                                                        on:click=move |ev: web_sys::MouseEvent| {
                                                            ev.stop_propagation();
                                                            let current = menu_open_key.get_untracked();
                                                            if current.as_deref() == Some(&key_for_menu) {
                                                                menu_open_key.set(None);
                                                            } else {
                                                                clear_action_states();
                                                                menu_open_key.set(Some(key_for_menu.clone()));
                                                            }
                                                        }
                                                    >
                                                        "⋯"
                                                    </button>
                                                </button>
                                                // Dropdown menu
                                                {if is_menu_open {
                                                    view! {
                                                        <div class="glass absolute right-0 top-full mt-1 z-50 min-w-[120px]
                                                                    bg-surface-overlay/85 border border-border rounded-lg shadow-xl
                                                                    py-1 text-xs">
                                                            <button
                                                                class="w-full text-left px-3 py-1.5 text-text-secondary
                                                                       hover:bg-surface-sunken hover:text-text-primary transition-colors"
                                                                on:click=move |ev: web_sys::MouseEvent| {
                                                                    ev.stop_propagation();
                                                                    menu_open_key.set(None);
                                                                    edit_text.set(label_for_edit.clone());
                                                                    editing_key.set(Some(key_for_edit.clone()));
                                                                }
                                                            >
                                                                {move || t_string!(i18n, chat.rename).to_string()}
                                                            </button>
                                                            <button
                                                                class="w-full text-left px-3 py-1.5 text-red-400
                                                                       hover:bg-red-500/10 transition-colors"
                                                                on:click=move |ev: web_sys::MouseEvent| {
                                                                    ev.stop_propagation();
                                                                    menu_open_key.set(None);
                                                                    deleting_key.set(Some(key_for_del_menu.clone()));
                                                                }
                                                            >
                                                                {move || t_string!(i18n, common.delete).to_string()}
                                                            </button>
                                                        </div>
                                                    }.into_any()
                                                } else {
                                                    view! { <span /> }.into_any()
                                                }}
                                            </div>
                                        }.into_any()
                                    }
                                })
                                .collect::<Vec<_>>()}
                        </div>
                    }
                    .into_any()
                }}
            </div>
            // Bottom status bar — gateway state + active run count.
            <crate::components::sidebar::SessionStatusBar />
        </div>
    }
}

fn format_session_subtitle(session: &SessionEntry) -> String {
    let msg_count = session.message_count;
    // `0` is the row's "no timestamp" — the field is a plain `i64` on the wire
    // with a `#[serde(default)]`, so an older core and a session the server
    // never stamped both arrive as the epoch. Rendering 1970 for either would
    // be a date this client invented.
    if session.updated_at > 0 {
        // Format Unix epoch seconds as MM-DD using js_sys::Date (WASM-safe)
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(
            session.updated_at as f64 * 1000.0,
        ));
        let month = date.get_month() + 1; // 0-based in JS
        let day = date.get_date();
        format!("{msg_count} msgs - {month:02}-{day:02}")
    } else {
        format!("{msg_count} messages")
    }
}

#[cfg(test)]
mod gauge_tests {
    use super::{occupancy_from_history, ContextUsage};
    use crate::api::chat::ChatMessage;
    use shared_ui_logic::transcript::{project_occupancy, ContextOccupancy};

    fn user(content: &str) -> ChatMessage {
        ChatMessage {
            role: "user".into(),
            content: content.into(),
            run_id: None,
            timestamp: None,
            metadata: None,
            tool_call: None,
            context_tokens: None,
            context_window: None,
            total_tokens: None,
            author_user_id: None,
            source_seq: None,
        }
    }

    fn assistant(used: Option<u32>, window: Option<u32>, total: Option<u64>) -> ChatMessage {
        ChatMessage {
            role: "assistant".into(),
            content: "ok".into(),
            run_id: Some("r".into()),
            timestamp: None,
            metadata: None,
            tool_call: None,
            context_tokens: used,
            context_window: window,
            total_tokens: total,
            author_user_id: None,
            source_seq: None,
        }
    }

    #[test]
    fn none_when_no_turn_carries_occupancy() {
        // Pre-change sessions (or no-LLM turns) leave the gauge hidden.
        let h = vec![user("hi"), assistant(None, None, None)];
        assert!(occupancy_from_history(&h).is_none());
    }

    #[test]
    fn picks_latest_assistant_occupancy() {
        // Two completed turns → the most recent occupancy wins.
        let h = vec![
            user("a"),
            assistant(Some(10_000), Some(200_000), Some(12_000)),
            user("b"),
            assistant(Some(42_000), Some(200_000), Some(55_000)),
        ];
        assert_eq!(
            occupancy_from_history(&h),
            Some(ContextUsage::Current(project_occupancy(
                Some(42_000),
                Some(200_000),
                Some(55_000),
            )))
        );
    }

    #[test]
    fn newer_unknown_model_does_not_borrow_old_window() {
        let h = vec![
            assistant(Some(128_000), Some(512_000), Some(150_000)),
            assistant(Some(40_000), Some(0), Some(41_000)),
        ];
        assert_eq!(
            occupancy_from_history(&h),
            Some(ContextUsage::Previous(project_occupancy(
                Some(128_000),
                Some(512_000),
                Some(150_000),
            )))
        );
        assert_eq!(
            occupancy_from_history(&h[1..]),
            Some(ContextUsage::Current(ContextOccupancy::Unknown))
        );
    }

    #[test]
    fn history_distinguishes_zero_usage_from_capacity_only() {
        let h = vec![assistant(Some(0), Some(512_000), None)];
        assert_eq!(
            occupancy_from_history(&h).and_then(|usage| usage.occupancy().fraction()),
            Some(0.0)
        );
        let h = vec![assistant(None, Some(512_000), None)];
        assert_eq!(
            occupancy_from_history(&h),
            Some(ContextUsage::Current(ContextOccupancy::CapacityOnly {
                window_tokens: 512_000
            }))
        );
    }
}

#[cfg(test)]
mod rehydrate_tests {
    use super::session_update_needs_rehydrate;

    const MINE: &str = "run-this-tab-sent-it";
    const THEIRS: &str = "run-someone-else-sent-it";

    fn started_here(run: &str) -> bool {
        run == MINE
    }

    /// The defect this predicate replaces: `origin_channel` is `"gui:chat"` for
    /// BOTH of these frames, so the old channel-class test answered "mine" to
    /// both and a second member's turn never reached the transcript. The two
    /// assertions must disagree while the channel is held constant — that is the
    /// whole claim, and either one alone would still pass under the old rule.
    #[test]
    fn gui_chat_alone_no_longer_decides_it() {
        assert!(
            !session_update_needs_rehydrate("gui:chat", Some(MINE), started_here),
            "our own run must not reload over the transcript we just streamed"
        );
        assert!(
            session_update_needs_rehydrate("gui:chat", Some(THEIRS), started_here),
            "another Panel's run on this session must reload — same channel literal"
        );
    }

    /// An update no run caused (topic rename, title, lifecycle) leaves the
    /// transcript alone. This arm is deliberately KEPT: those frames publish
    /// with no origin at all.
    #[test]
    fn an_update_no_run_caused_is_not_a_rehydrate() {
        assert!(!session_update_needs_rehydrate("", None, started_here));
        // Belt and braces: an absent channel wins even if a run id leaked in.
        assert!(!session_update_needs_rehydrate(
            "",
            Some(THEIRS),
            started_here
        ));
    }

    /// External surfaces keep working: they carry their real channel id, and
    /// their run was never started here.
    #[test]
    fn an_external_surface_still_mirrors() {
        assert!(session_update_needs_rehydrate(
            "telegram",
            Some(THEIRS),
            started_here
        ));
    }

    /// Against a core that predates `origin_run_id`, an unidentifiable run
    /// counts as somebody else's — the safer half of that version skew.
    #[test]
    fn an_unidentified_run_counts_as_someone_elses() {
        assert!(session_update_needs_rehydrate(
            "gui:chat",
            None,
            started_here
        ));
    }
}

#[cfg(test)]
mod last_run_face_tests {
    use super::{last_run_notice, run_badge, RunBadge, SessionEntry};
    use crate::i18n::{td_string, Locale};
    use aleph_protocol::{DanglingCallView, LastRunState, RunProgressView};

    /// `n` calls that crossed the dispatch line and never came back.
    fn dangling(n: usize) -> Vec<DanglingCallView> {
        (0..n)
            .map(|i| DanglingCallView {
                call_id: format!("call-{i}"),
                tool_name: "shell".into(),
                provenance: DanglingCallView::THIS_RESTART.into(),
                denied: false,
                parked: None,
            })
            .collect()
    }

    fn interrupted() -> LastRunState {
        LastRunState {
            disposition: LastRunState::INTERRUPTED.into(),
            run_id: Some("run-9".into()),
            trailing_starts: 1,
            dangling: dangling(3),
            progress: Some(RunProgressView {
                tool_calls_dispatched: 5,
                tool_calls_answered: 2,
                assistant_messages: 1,
                last_activity_ms: Some(1_750_000_000_000),
            }),
            contradictions: Vec::new(),
            inspected: true,
        }
    }

    /// One sentence, carrying the numbers the attach face actually looked up.
    /// They are the server's reduction rendered, never recounted here — and the
    /// assertions are on the digits rather than on the words around them, which
    /// are localised.
    #[test]
    fn history_with_interrupted_last_run_pushes_one_system_notice() {
        let notice =
            last_run_notice(&interrupted(), Locale::default()).expect("an interrupted run is news");
        assert!(
            notice.contains("2/5"),
            "the landed/dispatched pair rides: {notice}"
        );
        assert!(
            notice.contains('3'),
            "and so does the count nobody can vouch for: {notice}"
        );
    }

    /// The same reduction with no progress recorded says the word alone —
    /// zeroes would read as "nothing was lost".
    #[test]
    fn an_interrupted_run_with_no_progress_prints_no_numbers() {
        let bare = LastRunState {
            progress: None,
            dangling: Vec::new(),
            ..interrupted()
        };
        let notice = last_run_notice(&bare, Locale::default()).expect("still news");
        assert!(
            !notice.contains('0'),
            "an unmeasured run must not report zeroes: {notice}"
        );
    }

    /// A run that finished is not news, and neither is a conversation the
    /// server said nothing about — but those are different silences, and only
    /// this one is an assertion about a fact.
    #[test]
    fn clean_last_run_pushes_none() {
        let clean = LastRunState {
            disposition: LastRunState::CLEAN.into(),
            inspected: true,
            ..LastRunState::default()
        };
        assert_eq!(last_run_notice(&clean, Locale::default()), None);
    }

    /// A refused log is not a clean one. The tag is what an operator takes to
    /// `aleph doctor`, so it rides in the sentence.
    #[test]
    fn log_inconsistent_pushes_doctor_notice() {
        let refused = LastRunState {
            disposition: LastRunState::LOG_INCONSISTENT.into(),
            contradictions: vec!["session-log-duplicate-dispatch".into()],
            inspected: true,
            ..LastRunState::default()
        };
        let notice = last_run_notice(&refused, Locale::default()).expect("a refused log is news");
        assert!(
            notice.contains("session-log-duplicate-dispatch") && notice.contains("doctor"),
            "{notice}"
        );
    }

    /// A log can hold dispatched calls that never came back and carry no run
    /// marker at all — `never_ran`, not `interrupted`. A notice keyed on the
    /// word alone would leave those calls rendered by nobody.
    #[test]
    fn dangling_calls_are_reported_even_when_the_word_is_not_interrupted() {
        let unmarked = LastRunState {
            disposition: LastRunState::NEVER_RAN.into(),
            dangling: dangling(2),
            inspected: true,
            ..LastRunState::default()
        };
        let notice = last_run_notice(&unmarked, Locale::default()).expect("lost calls are news");
        assert!(notice.contains('2'), "the count rides: {notice}");
    }

    /// §6.1: a call the log shows parked at a gate never completed, and the
    /// sentence must not count it among the outcomes nobody can vouch for.
    /// The split comes from the protocol's own predicate, so a parked call is
    /// the same bucket as a denied one on every face.
    #[test]
    fn parked_calls_are_counted_as_never_completed_not_unknown() {
        let mut lr = interrupted();
        lr.dangling[0].parked = Some("approval".into());
        let notice = last_run_notice(&lr, Locale::default()).expect("news");
        // The digits in the order the sentence says them — 2/5 landed, 2
        // unknown, 1 never completed. Locale-independent, and a swapped split
        // would read "…1…2" rather than merely "contains a 1".
        let digits: String = notice.chars().filter(char::is_ascii_digit).collect();
        assert_eq!(digits, "2521", "{notice}");
        assert_ne!(
            notice,
            last_run_notice(&interrupted(), Locale::default()).unwrap(),
            "a parked call changes the sentence"
        );
        let all_parked = LastRunState {
            disposition: LastRunState::NEVER_RAN.into(),
            inspected: true,
            dangling: lr
                .dangling
                .iter()
                .map(|d| DanglingCallView {
                    parked: Some("clarification".into()),
                    ..d.clone()
                })
                .collect(),
            ..LastRunState::default()
        };
        let n = last_run_notice(&all_parked, Locale::default())
            .expect("never-completed calls are news too");
        // Exactly the standalone parked line, rendered through the same key
        // the notice uses — a swapped split would print the "no receipt"
        // sentence for 3 instead, which also carries a lone '3'.
        assert_eq!(
            n,
            td_string!(Locale::default(), narration.last_run_parked, parked = 3_i64).to_string(),
            "only-parked calls get the parked line alone"
        );
    }

    /// The list face fills the word and nothing else, and that is enough to
    /// badge the row. Its empty `dangling` is not evidence — `dangling()`
    /// withholds it — so the badge is derived from the word, never from a list
    /// nobody populated.
    #[test]
    fn sidebar_row_shows_interrupted_badge_from_list_face() {
        let row = SessionEntry {
            key: "agent:main:main:s1".into(),
            last_run: Some(LastRunState::from_markers(
                LastRunState::INTERRUPTED,
                Some("run-3".into()),
                2,
            )),
            ..SessionEntry::default()
        };
        assert!(row.last_run.as_ref().unwrap().dangling().is_none());
        assert_eq!(run_badge(&row), Some(RunBadge::Interrupted));
    }

    /// The two silences a row can carry, neither of which earns a badge — and
    /// the one that must never be painted as "fine" is the first.
    #[test]
    fn a_silent_or_clean_row_carries_no_badge() {
        let silent = SessionEntry {
            key: "agent:main:main:s2".into(),
            ..SessionEntry::default()
        };
        assert_eq!(run_badge(&silent), None);

        let clean = SessionEntry {
            key: "agent:main:main:s3".into(),
            last_run: Some(LastRunState::from_markers(LastRunState::CLEAN, None, 0)),
            ..SessionEntry::default()
        };
        assert_eq!(run_badge(&clean), None);
    }

    /// §5.2: the server's word for "your message reached the log and no run
    /// answered it". It is news on the attach face (one sentence, no numbers
    /// — nothing ran, so there is nothing to count).
    ///
    /// The row badge arm exists for exhaustiveness and the safe direction,
    /// but **a row cannot carry the word today**: `SessionEntry` is fed by
    /// `sessions.list`, whose `last_run_from_markers` is marker-only and by
    /// design never says `unanswered` (the message lives outside the
    /// markers). The second half here pins the arm, not a feature — if rows
    /// should show it, the list face needs a bounded tail read.
    #[test]
    fn an_unanswered_attach_face_is_news_and_the_row_badge_arm_is_pinned_though_unreachable() {
        let unanswered = LastRunState {
            disposition: LastRunState::UNANSWERED.into(),
            inspected: true,
            ..LastRunState::default()
        };
        let notice =
            last_run_notice(&unanswered, Locale::default()).expect("an unanswered message is news");
        assert!(
            notice.contains("not answered"),
            "the en sentence names the fact: {notice}"
        );

        let row = SessionEntry {
            key: "agent:main:main:s5".into(),
            last_run: Some(LastRunState::from_markers(
                LastRunState::UNANSWERED,
                None,
                0,
            )),
            ..SessionEntry::default()
        };
        assert_eq!(run_badge(&row), Some(RunBadge::Unanswered));
    }

    /// A word this build has never heard of is "cannot vouch", not "fine" —
    /// the same reading the shared type gives it.
    #[test]
    fn an_unknown_disposition_is_not_read_as_clean() {
        let odd = LastRunState {
            disposition: "quarantined".into(),
            inspected: true,
            ..LastRunState::default()
        };
        assert!(last_run_notice(&odd, Locale::default()).is_some_and(|n| n.contains("quarantined")));
        let row = SessionEntry {
            key: "agent:main:main:s4".into(),
            last_run: Some(odd),
            ..SessionEntry::default()
        };
        assert_eq!(run_badge(&row), Some(RunBadge::Unknown));
    }

    /// The notice exists only if something renders it. This pins the wire:
    /// `hydrate_session_history` pushes what `last_run_notice` returns into the
    /// transcript as a `role: "system"` row, which is the row
    /// `platform/wide/views/chat/messages.rs` draws as `SystemNoticeRow`. A
    /// decision function with no push site is scaffolding (criterion #7), and
    /// nothing else in this crate would go red for it.
    #[test]
    fn the_notice_is_pushed_into_the_transcript_as_a_system_row() {
        let src = include_str!("chat_sidebar.rs");
        // `production_lines`, not a cut at the first `#[cfg(test)]` marker:
        // that cut only under-scans, and an under-scanning guard reports a
        // clean pass for whatever it could not see.
        let production = crate::i18n_census::production_lines(src)
            .into_iter()
            .map(|(_, line)| line)
            .collect::<Vec<_>>()
            .join("\n");
        let hydrate = production
            .split("async fn hydrate_session_history(")
            .nth(1)
            .expect("hydrate_session_history must exist");
        let body = hydrate
            .split("pub(crate) fn last_run_notice")
            .next()
            .unwrap_or_default();
        // Self-protection: a scan that matched nothing would agree with
        // everything below it.
        assert!(
            body.contains("ChatApi::history"),
            "the scan found no hydrate body — the guard is blind, not clean"
        );
        assert!(
            body.contains("last_run_notice"),
            "the reduction the server sent must reach the transcript"
        );
        assert!(
            body.contains("role: \"system\".to_string()"),
            "it is pushed as the row SystemNoticeRow draws"
        );
    }
}
