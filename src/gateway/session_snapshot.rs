//! One reading of "what settings is this conversation running under".
//!
//! A session's knobs are persisted in two places and nowhere else: the
//! `identity_meta.custom` bag (`exec_tier` / `session_mode` / `think_level` /
//! `memory_mode` / `model_pin` / `project_root`) and the `sessions` row's own
//! columns (`model`, `model_provider`, the usage counters). Both have been
//! durable for a long time. What was missing is a **reader**: no response
//! handed them to a client that re-attached to a conversation by key, so a
//! client that reopened a thread painted the *install* defaults over a
//! conversation the server was still governing by its *own* values.
//!
//! This module is that reader, and there is deliberately only one of it. Two
//! surfaces need the answer — `chat.history` (attach) and `sessions.list`
//! (browse) — and a knob decoded two ways is a knob whose two surfaces can
//! disagree about whether it is set. `sessions.list` used to decode three of
//! them inline; it now goes through here, which is also how `think_level` (the
//! twin that was simply never added) reached that surface at all.
//!
//! Every getter returns `None` for *both* "absent" and "JSON null", because
//! that is what the writers mean: `sessions.patch` clears an override by
//! writing `null`, and the run loop treats absent and null identically. A
//! client must render `None` as "follows the global default" — never as a
//! concrete value of its own choosing, which is the mistake that made a
//! restarted terminal claim a tier the session did not have.

use aleph_protocol::{DanglingCallView, LastRunState, RunProgressView, SessionSnapshot};

use crate::gateway::session_store::types::SessionMetadata;
use crate::session::events::SessionEventRecord;
use crate::session::reduction::{
    reduce_run, DanglingProvenance, LogContradiction, RunDisposition, RunProgress,
};
use crate::session::store::UndecodableRecord;

/// Legacy display hint. Only a versioned binding can select a personal workspace.
pub const PROJECT_ROOT_SESSION_KEY: &str = "project_root";

/// The knob vocabulary a `RunStarted` envelope freezes, in the envelope's own
/// declaration order.
///
/// Four of these are `identity_meta.custom` keys — spelled here by their
/// constants, so a renamed key moves both readers at once. The last two are
/// the session row's own columns and are spelled literally because there is no
/// constant to borrow: nothing else keys a bag by them.
///
/// It exists so the two shapes cannot drift: a census test in
/// [`crate::session::events`] asserts this array plus
/// [`crate::gateway::resume_coordinator::RUN_ENVELOPE_FACT_KEYS`] (the
/// envelope's two per-run facts, which are not knobs and are deliberately not
/// filed here) equals [`crate::session::events::RunEnvelopeSnapshot`]'s key
/// set. A new envelope field therefore has to be filed as a knob here or as a
/// fact there before the build is green.
///
/// What it does **not** catch, said out loud: a knob added to
/// [`SessionSnapshot`] and to neither of those two. `SessionSnapshot` carries
/// identity, usage counters and a label alongside its knobs, and nothing in
/// its shape says which fields are knobs — so there is no set to derive that
/// question from, only a list to keep.
pub const RUN_ENVELOPE_KNOB_KEYS: [&str; 6] = [
    crate::config::types::policies::EXEC_TIER_SESSION_KEY,
    crate::config::types::policies::MODE_SESSION_KEY,
    crate::agents::thinking::THINK_LEVEL_SESSION_KEY,
    crate::memory::session_memory_mode::MEMORY_MODE_SESSION_KEY,
    "model",
    "model_provider",
];

/// Read one `identity_meta.custom` string, treating JSON `null` as absent.
///
/// The single decoder for every knob. Inlining `im.custom.get(k)?.as_str()` at
/// each call site is how `sessions.list` came to decode three knobs and
/// `chat.history` zero — the shape is trivial, which is exactly why it gets
/// copied instead of shared.
#[must_use]
pub fn custom_str(meta: &SessionMetadata, key: &str) -> Option<String> {
    meta.identity_meta
        .as_ref()?
        .custom
        .get(key)?
        .as_str()
        .map(str::to_string)
}

/// Build the client-facing settings snapshot for a session.
///
/// Pure: it reads the metadata it is given and invents nothing. In particular
/// it does **not** fall back to the global tier/mode/think defaults — the
/// server resolves those per turn from live config, and a snapshot that baked
/// today's global value in would go stale the moment the config changed while
/// still looking authoritative.
#[must_use]
pub fn snapshot_from_metadata(meta: &SessionMetadata) -> SessionSnapshot {
    SessionSnapshot {
        directory: crate::gateway::handlers::session::project_directory(meta),
        ..list_snapshot(meta)
    }
}

/// A list row needs only stored fields. Never walk project directories for a page of rows.
pub(crate) fn list_snapshot(meta: &SessionMetadata) -> SessionSnapshot {
    use crate::config::types::policies::{
        ModeChoice, SessionMode, EXEC_TIER_SESSION_KEY, MODE_SESSION_KEY,
    };
    use crate::gateway::session_store::thinking::session_level;
    use crate::memory::session_memory_mode::MEMORY_MODE_SESSION_KEY;
    use crate::providers::session_model_handle::{
        MODEL_PIN_PROVIDER_SESSION_KEY, MODEL_PIN_SESSION_KEY,
    };

    // Team metadata may still carry an automatic Work stamp from older builds.
    // Only a matching run can replace the initial Chat lock.
    let team = crate::routing::session_key::SessionKey::from_key_string(&meta.key)
        .as_ref()
        .is_some_and(crate::teams::run_mode::is_team_session);
    SessionSnapshot {
        recovery: None,
        session_key: meta.key.clone(),
        agent_id: meta.agent_id.clone(),
        agent_binding: None,
        project_id: match meta
            .scope_id
            .as_deref()
            .and_then(crate::scope::ScopeId::parse)
        {
            Some(crate::scope::ScopeId::Project(id)) => Some(id),
            _ => None,
        },
        mode: custom_str(meta, MODE_SESSION_KEY)
            .filter(|id| !team && ModeChoice::from_id(id).is_some()),
        default_mode: None,
        fixed_mode: team.then(|| SessionMode::Chat.id().to_owned()),
        exec_tier: custom_str(meta, EXEC_TIER_SESSION_KEY),
        think_level: session_level(meta).map(|level| level.id().to_owned()),
        memory_mode: custom_str(meta, MEMORY_MODE_SESSION_KEY),
        model_pin: custom_str(meta, MODEL_PIN_SESSION_KEY),
        model_pin_provider: custom_str(meta, MODEL_PIN_PROVIDER_SESSION_KEY),
        model: meta.model.clone(),
        model_provider: meta.model_provider.clone(),
        input_tokens: meta.input_tokens,
        output_tokens: meta.output_tokens,
        total_tokens: meta.total_tokens,
        estimated_cost_usd: meta.estimated_cost_usd,
        message_count: meta.message_count,
        compaction_count: meta.compaction_count,
        project_root: crate::gateway::caller_identity::caller_may_choose_directory()
            .then(|| custom_str(meta, PROJECT_ROOT_SESSION_KEY))
            .flatten(),
        directory: None,
        label: meta.label.clone(),
        // Filled by the caller that has the log in hand — see
        // [`last_run_from_events`]. `None` here is "nobody asked", which is
        // what a snapshot built from metadata alone can honestly say.
        last_run: None,
        mode_route: None,
    }
}

/// The attach face's answer to "what did the newest run do", from the whole log.
///
/// Wraps [`reduce_run`] and renders its result; it never re-derives a
/// disposition of its own. An `Err` — the reducer refusing a log whose seqs go
/// backwards, or a marker slice with a stray event in it — becomes
/// [`LastRunState::LOG_INCONSISTENT`] carrying the contradiction's tag.
/// **Not** `Clean`, and not a silent `None`: the reducer's refusal means "I do
/// not know what state this run is in", and the only reading that survives
/// contact with a client is one that says so (criterion #8).
///
/// `inspected` is `true`, which is what makes an empty `dangling` mean
/// something here: this face looked.
#[must_use]
pub fn last_run_from_events(events: &[SessionEventRecord]) -> LastRunState {
    last_run_from_reduction(reduce_run(events))
}

/// The active run may already have changed while history was loading.
/// Never search past a newer marker for an older run's envelope.
pub(crate) fn apply_run_modes(
    snapshot: &mut SessionSnapshot,
    events: &[SessionEventRecord],
    active_run: Option<&str>,
    last: &LastRunState,
) {
    use crate::config::types::policies::SessionMode;
    use crate::session::events::SessionEvent;

    let Some(run_id) = last.run_id.as_deref().filter(|id| !id.is_empty()) else {
        return;
    };
    if active_run.is_some_and(|active| active != run_id) {
        return;
    }
    for record in events.iter().rev() {
        let envelope = match &record.event {
            SessionEvent::RunFinished { run_id: id, .. } if id != run_id => return,
            SessionEvent::RunStarted {
                run_id: id,
                envelope: Some(envelope),
                ..
            } if id == run_id => envelope,
            SessionEvent::RunStarted { .. } => return,
            _ => continue,
        };
        let Some(mode) = envelope
            .session_mode
            .as_deref()
            .and_then(SessionMode::from_id)
        else {
            return;
        };
        if snapshot.fixed_mode.is_some() {
            snapshot.fixed_mode = Some(mode.id().to_owned());
        } else if let Some(reason) = envelope.mode_route_reason.as_ref().filter(|reason| {
            reason.as_str() != "legacy"
                && !super::execution_engine::TaskMode::is_task_reason(reason)
        }) {
            snapshot.mode_route = Some(aleph_protocol::ModeRouteSnapshot {
                run_id: run_id.to_owned(),
                mode: mode.id().to_owned(),
                reason: reason.clone(),
            });
        }
        return;
    }
}

pub(crate) fn last_run_from_recovery_events(
    snapshot: &crate::session::store::RecoveryEvents,
) -> LastRunState {
    last_run_from_reduction(crate::session::reduction::reduce_recovery_run(snapshot))
}

fn last_run_from_reduction(
    result: Result<crate::session::reduction::RunReduction, LogContradiction>,
) -> LastRunState {
    let reduction = match result {
        Ok(r) => r,
        Err(contradiction) => return last_run_refused(&contradiction),
    };

    // "This session has never run anything" is not the same answer as "its
    // newest run finished cleanly", and both come back from the reducer as
    // `Clean`. The difference is whether the log holds a marker at all, and
    // that is derived from the reduction rather than re-scanned: `run_anchor`
    // is `Some` for every `RunStarted`, and a `RunFinished` with no start of
    // its own is exactly what `FinishWithoutStart` reports.
    let has_marker = reduction.run_anchor.is_some()
        || reduction
            .contradictions
            .iter()
            .any(|c| matches!(c, LogContradiction::FinishWithoutStart { .. }));

    // `trailing_starts` is the wire key's historical spelling; its value is
    // the reducer's `attempts` (the `ResumeAttempted` count since the last
    // finish) — see `LastRunState::trailing_starts`.
    let (disposition, attempts) = match reduction.disposition {
        RunDisposition::Interrupted { attempts } => (LastRunState::INTERRUPTED, attempts),
        RunDisposition::Unanswered { attempts, .. } => (LastRunState::UNANSWERED, attempts),
        RunDisposition::Clean if has_marker => (LastRunState::CLEAN, 0),
        RunDisposition::Clean => (LastRunState::NEVER_RAN, 0),
    };

    LastRunState {
        disposition: disposition.to_string(),
        run_id: reduction.run_id.clone(),
        trailing_starts: attempts,
        dangling: reduction.dangling.iter().map(dangling_view).collect(),
        // A run that recorded nothing says so with `None`; `inspected` is what
        // separates that from "this face does not carry progress".
        progress: (reduction.progress != RunProgress::default())
            .then(|| progress_view(&reduction.progress)),
        contradictions: reduction
            .contradictions
            .iter()
            .map(|c| c.tag().to_string())
            .collect(),
        inspected: true,
    }
}

/// The attach face's refusal: the log was opened and would not be read.
///
/// [`LastRunState::LOG_INCONSISTENT`] carrying the contradiction's tag,
/// `inspected: true` — this face looked, and what it found is that it cannot
/// say. Shared by [`last_run_from_events`] (the reducer refused) and the
/// `chat.history` handler (the store refused to decode a row), so one refusal
/// has one shape on the wire.
#[must_use]
pub fn last_run_refused(contradiction: &LogContradiction) -> LastRunState {
    LastRunState {
        disposition: LastRunState::LOG_INCONSISTENT.to_string(),
        contradictions: vec![contradiction.tag().to_string()],
        inspected: true,
        ..LastRunState::default()
    }
}

/// The list face's answer, from one session's run markers alone.
///
/// Cheap enough to run for every row of `sessions.list`, and it can answer
/// exactly one question: the disposition word plus the two facts markers carry.
/// [`LastRunState::inspected`] is `false`, so a reader cannot mistake the empty
/// `dangling` list for "no tool calls were lost".
///
/// `markers` is what `load_run_markers` said for this session: `Ok(&[])` is a
/// session with no markers (`never_ran`); `Err` is a marker row this build
/// could not decode, which lists as `log_inconsistent` under the
/// undecodable-record tag — never as `never_ran` (criterion #8).
#[must_use]
pub fn last_run_from_markers(
    markers: Result<&[SessionEventRecord], &UndecodableRecord>,
) -> LastRunState {
    // `reduce_run` over a marker slice is the same derivation the attach face
    // uses, so the two faces cannot disagree about the word. It is fed markers
    // rather than a full log on purpose: `load_run_markers` is one indexed
    // query for every session, and reducing every session's whole log to paint
    // a list would be a different kind of wrong.
    let verdict = match markers {
        Ok([]) => return LastRunState::from_markers(LastRunState::NEVER_RAN, None, 0),
        Ok(markers) => reduce_run(markers),
        Err(undecodable) => Err(LogContradiction::from(undecodable)),
    };
    let reduction = match verdict {
        Ok(r) => r,
        Err(contradiction) => {
            let mut state = LastRunState::from_markers(LastRunState::LOG_INCONSISTENT, None, 0);
            state.contradictions = vec![contradiction.tag().to_string()];
            return state;
        }
    };
    let (disposition, attempts) = match reduction.disposition {
        RunDisposition::Interrupted { attempts } => (LastRunState::INTERRUPTED, attempts),
        // Unreachable from a marker slice — the message tail is what carries
        // the unanswered seed, and this face never reads it (`inspected:
        // false` is its own admission). Rendered anyway rather than folded
        // into `clean`: a wider slice must not come out as the reassuring word.
        RunDisposition::Unanswered { attempts, .. } => (LastRunState::UNANSWERED, attempts),
        RunDisposition::Clean => (LastRunState::CLEAN, 0),
    };
    let mut state = LastRunState::from_markers(disposition, reduction.run_id.clone(), attempts);
    state.contradictions = reduction
        .contradictions
        .iter()
        .map(|c| c.tag().to_string())
        .collect();
    state
}

fn dangling_view(call: &crate::session::reduction::DanglingCall) -> DanglingCallView {
    DanglingCallView {
        call_id: call.call_id.clone(),
        tool_name: call.tool_name.clone(),
        provenance: match call.provenance {
            DanglingProvenance::ThisRestart => DanglingCallView::THIS_RESTART,
            DanglingProvenance::EarlierRun | DanglingProvenance::RunAborted => {
                DanglingCallView::EARLIER_RUN
            }
        }
        .to_string(),
        denied: call.denied,
        // The wire word is the event's serde word (`ParkReason::as_str`), so a
        // client reads the same spelling off `chat.history` as off the log.
        parked: call.parked.map(|r| r.as_str().to_string()),
    }
}

fn progress_view(progress: &RunProgress) -> RunProgressView {
    RunProgressView {
        tool_calls_dispatched: u32::try_from(progress.tool_calls_dispatched).unwrap_or(u32::MAX),
        tool_calls_answered: u32::try_from(progress.tool_calls_answered).unwrap_or(u32::MAX),
        assistant_messages: u32::try_from(progress.assistant_messages).unwrap_or(u32::MAX),
        last_activity_ms: progress.last_activity_at,
    }
}

#[cfg(test)]
mod last_run_tests {
    use super::*;
    use crate::session::events::{ParkReason, RunOutcome, SessionEvent, ToolOutput, TurnId};
    use aleph_protocol::LastRunDisposition;

    fn rec(seq: u64, event: SessionEvent) -> SessionEventRecord {
        SessionEventRecord {
            seq,
            event,
            created_at_ms: seq as i64 * 10,
        }
    }

    fn started(run: &str) -> SessionEvent {
        SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: run.to_string(),
            at: 1,
            project_root: None,
            envelope: None,
            telecom_provenance:
                crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        }
    }

    fn started_in(run: &str, mode: &str, reason: Option<&str>) -> SessionEvent {
        let mut start = started(run);
        if let SessionEvent::RunStarted { envelope, .. } = &mut start {
            *envelope = Some(crate::session::events::RunEnvelopeSnapshot {
                session_mode: Some(mode.into()),
                mode_route_reason: reason.map(str::to_owned),
                ..Default::default()
            });
        }
        start
    }

    fn history_snapshot(
        meta: &SessionMetadata,
        events: &[SessionEventRecord],
        active: Option<&str>,
    ) -> SessionSnapshot {
        let mut snapshot = snapshot_from_metadata(meta);
        let last = last_run_from_events(events);
        apply_run_modes(&mut snapshot, events, active, &last);
        snapshot
    }

    #[test]
    fn team_snapshot_tracks_matching_run() {
        use crate::routing::session_key::SessionKey;
        use crate::teams::run_mode::{TEAM_CHAT_TASK_TYPE, TEAM_TASK_TASK_TYPE};

        for kind in [TEAM_CHAT_TASK_TYPE, TEAM_TASK_TASK_TYPE] {
            let mut meta = super::tests::meta_with(serde_json::json!({ "session_mode": "work" }));
            meta.key = SessionKey::task("main", kind, "member").to_key_string();
            let before = snapshot_from_metadata(&meta);
            assert_eq!(before.mode, None);
            assert_eq!(before.fixed_mode.as_deref(), Some("chat"));

            let mut events = vec![
                rec(1, started_in("old", "work", None)),
                rec(2, finished("old")),
            ];
            let fixed = |events: &[SessionEventRecord], active: Option<&str>| {
                let snapshot = history_snapshot(&meta, events, active);
                assert_eq!(snapshot.mode, None);
                assert_eq!(snapshot.mode_route, None);
                snapshot.fixed_mode.unwrap()
            };
            assert_eq!(fixed(&events, None), "work");
            assert_eq!(fixed(&events, Some("new")), "chat");
            events.push(rec(3, started_in("new", "design", None)));
            assert_eq!(fixed(&events, Some("new")), "design");
            assert_eq!(fixed(&events, Some("old")), "chat");
            events.push(rec(4, finished("new")));
            assert_eq!(fixed(&events, None), "design");
            events.push(rec(5, finished("other")));
            assert_eq!(fixed(&events, None), "chat");
            events.push(rec(6, started("legacy")));
            assert_eq!(fixed(&events, None), "chat");
            events.push(rec(7, started_in("invalid", "auto", None)));
            assert_eq!(fixed(&events, None), "chat");
            events.push(rec(8, started_in("", "design", None)));
            assert_eq!(fixed(&events, None), "chat");
            events.push(rec(9, started_in("routed", "code", Some("model"))));
            assert_eq!(fixed(&events, Some("routed")), "code");
        }
    }

    #[test]
    fn personal_work_survives_a_different_run_mode() {
        let meta = super::tests::meta_with(serde_json::json!({ "session_mode": "work" }));
        let events = [rec(1, started_in("r", "design", None))];
        let snapshot = history_snapshot(&meta, &events, Some("r"));
        assert_eq!(snapshot.mode.as_deref(), Some("work"));
        assert_eq!(snapshot.fixed_mode, None);
        assert_eq!(snapshot.mode_route, None);
    }

    #[test]
    fn legacy_resume_clears_prior_route_without_reporting_a_fallback() {
        let meta = super::tests::meta_with(serde_json::json!({ "session_mode": "auto" }));
        let events = [
            rec(1, started_in("first", "code", Some("model"))),
            rec(2, started_in("resumed", "chat", Some("legacy"))),
        ];
        for active in [Some("resumed"), None] {
            let snapshot = history_snapshot(&meta, &events, active);
            assert_eq!(snapshot.mode_route, None);
        }
    }

    #[test]
    fn route_errors_survive_live_and_reloaded_snapshots() {
        let meta = super::tests::meta_with(serde_json::json!({ "session_mode": "auto" }));
        for reason in ["timeout", "invalid", "no_text"] {
            let mut events = vec![rec(1, started_in("r", "chat", Some(reason)))];
            for active in [Some("r"), None] {
                let route = history_snapshot(&meta, &events, active).mode_route.unwrap();
                assert_eq!(route.reason, reason);
                if active.is_some() {
                    events.push(rec(2, finished("r")));
                }
            }
        }
    }

    #[test]
    fn task_sources_do_not_appear_as_auto_routes() {
        let meta = super::tests::meta_with(serde_json::json!({ "session_mode": "auto" }));
        for reason in ["declared", "inherited", "background"] {
            let events = [rec(1, started_in("r", "code", Some(reason)))];
            let snapshot = history_snapshot(&meta, &events, Some("r"));
            assert_eq!(snapshot.mode.as_deref(), Some("auto"));
            assert_eq!(snapshot.mode_route, None);
        }
    }

    #[test]
    fn mode_route_never_leaks_past_a_new_marker() {
        let meta = super::tests::meta_with(serde_json::json!({ "session_mode": "auto" }));
        let mut events = vec![
            rec(1, started_in("r1", "design", Some("model"))),
            rec(2, finished("r1")),
        ];
        let last = history_snapshot(&meta, &events, None);
        assert_eq!(last.mode.as_deref(), Some("auto"));
        assert_eq!(last.mode_route.unwrap().mode, "design");
        assert!(history_snapshot(&meta, &events, Some("r2"))
            .mode_route
            .is_none());
        events.push(rec(3, started("r2")));
        assert!(history_snapshot(&meta, &events, Some("r2"))
            .mode_route
            .is_none());
        assert!(history_snapshot(&meta, &events, Some("r1"))
            .mode_route
            .is_none());
    }

    fn finished(run: &str) -> SessionEvent {
        SessionEvent::RunFinished {
            run_id: run.to_string(),
            outcome: RunOutcome::Completed,
            at: 2,
        }
    }

    fn requested(call: &str) -> SessionEvent {
        SessionEvent::ToolCallRequested {
            identity: None,
            turn_id: TurnId::new_v4(),
            call_id: call.to_string(),
            name: "bash_exec".to_string(),
            input: serde_json::json!({}),
            at: 3,
        }
    }

    fn turn_started() -> SessionEvent {
        SessionEvent::TurnStarted {
            turn_id: TurnId::new_v4(),
            trigger: crate::session::events::TurnTrigger::UserMessage,
            at: 3,
        }
    }

    fn user(text: &str) -> SessionEvent {
        SessionEvent::UserMessage {
            turn_id: TurnId::new_v4(),
            content: crate::session::events::MessageContent {
                text: text.to_string(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: 3,
            synthetic: false,
            author_user_id: None,
        }
    }

    fn result_for(call: &str) -> SessionEvent {
        SessionEvent::ToolResult {
            turn_id: TurnId::new_v4(),
            call_id: call.to_string(),
            output: ToolOutput {
                value: serde_json::json!("ok"),
                metadata: Default::default(),
            },
            at: 4,
        }
    }

    fn parked(call: &str, reason: ParkReason) -> SessionEvent {
        SessionEvent::ToolCallParked {
            turn_id: TurnId::new_v4(),
            call_id: call.to_string(),
            reason,
        }
    }

    /// §6.1 on the attach face: a call parked at a gate when the log ended
    /// carries the park's reason, and the string on the wire IS the event's
    /// serde word — pinned through the view for every reason the core can
    /// stamp, not through a literal this test would have written itself.
    #[test]
    fn a_parked_dangling_call_carries_the_reasons_wire_word() {
        for reason in ParkReason::ALL {
            let events = vec![
                rec(1, started("run-a")),
                rec(2, requested("c1")),
                rec(3, parked("c1", reason)),
            ];
            let view = last_run_from_events(&events);
            let dangling = view.dangling().expect("this face looked");
            assert_eq!(dangling.len(), 1, "{reason:?}");
            assert_eq!(
                dangling[0].parked.as_deref(),
                Some(reason.as_str()),
                "{reason:?}"
            );
            assert_eq!(
                serde_json::to_value(reason).unwrap(),
                serde_json::json!(dangling[0].parked),
                "the wire word is the serde word: {reason:?}"
            );
            assert!(
                dangling[0].never_completed() && !dangling[0].denied,
                "{reason:?}"
            );
        }
    }

    /// A run cut off mid-tool-call, rendered for a re-attaching client — and
    /// every number checked against the reduction itself rather than against a
    /// remembered figure, so the view can only ever say what the reducer said.
    #[test]
    fn an_interrupted_log_carries_the_reducers_numbers() {
        let events = vec![
            rec(1, started("run-a")),
            rec(2, requested("call-1")),
            rec(3, result_for("call-1")),
            rec(4, requested("call-2")),
        ];
        let reduction = reduce_run(&events).expect("reducible");
        let view = last_run_from_events(&events);

        assert_eq!(view.disposition(), LastRunDisposition::Interrupted);
        assert_eq!(view.run_id.as_deref(), Some("run-a"));
        // The wire key keeps its historical spelling; its value is the resume
        // attempt count, and nobody has stamped an attempt on this run.
        assert_eq!(view.trailing_starts, 0);
        assert!(view.inspected);

        let dangling = view.dangling().expect("this face looked");
        assert_eq!(dangling.len(), reduction.dangling.len());
        assert_eq!(dangling[0].call_id, "call-2");
        assert_eq!(dangling[0].tool_name, "bash_exec");
        assert_eq!(
            dangling[0].provenance,
            aleph_protocol::DanglingCallView::THIS_RESTART,
            "the call was dispatched by the run that is still open"
        );
        assert!(!dangling[0].denied);

        let progress = view.progress.expect("the run recorded something");
        assert_eq!(
            progress.tool_calls_dispatched as usize,
            reduction.progress.tool_calls_dispatched
        );
        assert_eq!(
            progress.tool_calls_answered as usize,
            reduction.progress.tool_calls_answered
        );
        assert_eq!(progress.tool_calls_dispatched, 2);
        assert_eq!(progress.tool_calls_answered, 1);
        assert_eq!(
            progress.last_activity_ms,
            reduction.progress.last_activity_at
        );
    }

    /// The three words that are not "interrupted", and the one distinction the
    /// reducer cannot make on its own: `Clean` comes back for a session whose
    /// run finished AND for one that never ran, and those are different answers
    /// to the operator.
    #[test]
    fn a_finished_run_is_clean_and_a_log_with_no_markers_never_ran() {
        let finished_log = vec![rec(1, started("run-a")), rec(2, finished("run-a"))];
        assert_eq!(
            last_run_from_events(&finished_log).disposition(),
            LastRunDisposition::Clean
        );

        // A log with tool activity but no run marker at all — the L0 fast path,
        // a backfill, a session older than the markers.
        let markerless = vec![rec(1, requested("call-1")), rec(2, result_for("call-1"))];
        assert_eq!(
            last_run_from_events(&markerless).disposition(),
            LastRunDisposition::NeverRan
        );
        assert_eq!(
            last_run_from_events(&[]).disposition(),
            LastRunDisposition::NeverRan
        );
    }

    /// §5.2: a user message the log holds and no run ever answered is its own
    /// word on the attach face. `trailing_starts` is the unanswered ratchet
    /// (no stamp yet), and this face looked.
    #[test]
    fn an_unanswered_log_is_reported_as_such() {
        let events = vec![
            rec(1, started("run-a")),
            rec(2, finished("run-a")),
            rec(3, user("still there?")),
        ];
        let view = last_run_from_events(&events);
        assert_eq!(view.disposition(), LastRunDisposition::Unanswered);
        assert_eq!(view.trailing_starts, 0);
        assert!(view.inspected);
        assert_ne!(view.disposition(), LastRunDisposition::Clean);
    }

    /// The production order — seed, then the run's marker, then the crash —
    /// is `interrupted` on this face too, never `unanswered`: the run picked
    /// the message up, and the lost call is named. Pinned here because the
    /// interrupted fixture above omits the seed.
    #[test]
    fn a_seed_a_run_picked_up_is_interrupted_on_the_attach_face() {
        let events = vec![
            rec(1, turn_started()),
            rec(2, user("hi")),
            rec(3, started("run-a")),
            rec(4, requested("call-1")),
        ];
        let view = last_run_from_events(&events);
        assert_eq!(view.disposition(), LastRunDisposition::Interrupted);
        assert_eq!(view.run_id.as_deref(), Some("run-a"));
        let dangling = view.dangling().expect("this face looked");
        assert_eq!(dangling.len(), 1);
        assert_eq!(dangling[0].call_id, "call-1");
    }

    /// A `RunFinished` whose start is not in this log is still a marker, so the
    /// session HAS run — reading it as `never_ran` would be a fresh lie built
    /// on the reducer's `Clean`.
    #[test]
    fn a_closing_marker_with_no_start_still_means_this_session_ran() {
        let split_tail = vec![rec(1, finished("run-a"))];
        let view = last_run_from_events(&split_tail);
        assert_eq!(view.disposition(), LastRunDisposition::Clean);
        assert!(
            view.contradictions
                .contains(&"session-log-finish-without-start".to_string()),
            "the report must still name what was odd: {:?}",
            view.contradictions
        );
    }

    /// The arm that must never decay to `Clean`. The reducer refusing a log
    /// means "I do not know what state this run is in", and a client is told
    /// exactly that, with the tag that names the doctor finding.
    #[test]
    fn a_log_the_reducer_refuses_is_log_inconsistent_never_clean() {
        let backwards = vec![rec(9, started("run-a")), rec(2, requested("call-1"))];
        let view = last_run_from_events(&backwards);
        assert_eq!(view.disposition(), LastRunDisposition::LogInconsistent);
        assert_eq!(
            view.contradictions,
            vec!["session-log-out-of-order-slice".to_string()]
        );
        assert!(
            view.inspected,
            "the log WAS opened; the answer is a refusal, not an absence"
        );
        assert_ne!(view.disposition(), LastRunDisposition::Clean);
    }

    /// The list face answers the same word off markers alone, and says it did
    /// not look at anything else — `dangling()` is `None`, not an empty list
    /// that would read as "no tool calls were lost".
    #[test]
    fn the_list_face_agrees_on_the_word_without_claiming_to_have_looked() {
        let markers = vec![
            rec(1, started("run-a")),
            rec(2, finished("run-a")),
            rec(3, started("run-b")),
        ];
        let listed = last_run_from_markers(Ok(&markers));
        assert_eq!(listed.disposition(), LastRunDisposition::Interrupted);
        assert_eq!(listed.run_id.as_deref(), Some("run-b"));
        assert_eq!(listed.trailing_starts, 0, "no ResumeAttempted stamp yet");
        assert!(!listed.inspected);
        assert_eq!(listed.dangling(), None);
        assert_eq!(listed.progress, None);
    }

    /// A session `load_run_markers` did not return has no markers, which is
    /// `never_ran` — not `clean`, and not an absent answer.
    #[test]
    fn a_session_with_no_markers_lists_as_never_ran() {
        let listed = last_run_from_markers(Ok(&[]));
        assert_eq!(listed.disposition(), LastRunDisposition::NeverRan);
        assert!(!listed.inspected);
    }

    /// A session whose marker slice did not decode is the list face's refusal:
    /// `log_inconsistent` under the undecodable-record tag. Not `never_ran` —
    /// which is what reading `Err` as "no markers" would have painted — and
    /// still `inspected: false`, because this face looked at markers alone.
    #[test]
    fn an_undecodable_marker_slice_lists_as_log_inconsistent_not_never_ran() {
        let bad = UndecodableRecord {
            seq: 4,
            kind_tag: Some("run_finished".into()),
            error: "unknown variant".into(),
        };
        let listed = last_run_from_markers(Err(&bad));
        assert_eq!(listed.disposition(), LastRunDisposition::LogInconsistent);
        assert_eq!(
            listed.contradictions,
            vec![LogContradiction::UndecodableRecord { seq: 4 }
                .tag()
                .to_string()]
        );
        assert!(!listed.inspected);
        // And the attach face's refusal for the same row carries the same tag,
        // with `inspected: true` — it opened the log.
        let attached = last_run_refused(&LogContradiction::from(&bad));
        assert_eq!(attached.disposition(), LastRunDisposition::LogInconsistent);
        assert_eq!(attached.contradictions, listed.contradictions);
        assert!(attached.inspected);
    }

    /// Both faces reduce through the same function, so they cannot disagree
    /// about the word for the same session. This is the assertion that goes red
    /// if either face grows a derivation of its own.
    #[test]
    fn the_two_faces_never_disagree_about_the_word() {
        for (log, markers) in [
            (
                vec![rec(1, started("r")), rec(2, requested("c"))],
                vec![rec(1, started("r"))],
            ),
            (
                vec![rec(1, started("r")), rec(2, finished("r"))],
                vec![rec(1, started("r")), rec(2, finished("r"))],
            ),
        ] {
            assert_eq!(
                last_run_from_events(&log).disposition(),
                last_run_from_markers(Ok(&markers)).disposition(),
                "the attach face and the list face gave one session two words"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::session_manager::SessionIdentityMeta;

    pub(super) fn meta_with(custom: serde_json::Value) -> SessionMetadata {
        let mut identity = SessionIdentityMeta::default();
        if let serde_json::Value::Object(map) = custom {
            for (k, v) in map {
                identity.custom.insert(k, v);
            }
        }
        SessionMetadata {
            key: "agent:main:main".to_string(),
            agent_id: "main".to_string(),
            identity_meta: Some(identity),
            ..SessionMetadata::default()
        }
    }

    #[test]
    fn snapshot_reads_project_scope_independently_of_run_directory() {
        let mut meta = meta_with(serde_json::json!({ "project_root": "/tmp/turn" }));
        meta.scope_id = Some(crate::scope::ScopeId::Project("p-room".into()).render());
        let snapshot = snapshot_from_metadata(&meta);
        assert_eq!(snapshot.project_id.as_deref(), Some("p-room"));
        assert_eq!(snapshot.project_root, None);
        meta.scope_id = None;
        assert_eq!(snapshot_from_metadata(&meta).project_id, None);
    }

    #[test]
    fn unknown_session_mode_inherits_like_turn_resolution() {
        let meta = meta_with(serde_json::json!({ "session_mode": "retired" }));
        assert_eq!(snapshot_from_metadata(&meta).mode, None);
        let meta = meta_with(serde_json::json!({ "session_mode": "auto" }));
        assert_eq!(snapshot_from_metadata(&meta).mode.as_deref(), Some("auto"));
    }

    #[test]
    fn every_persisted_knob_reaches_the_snapshot() {
        let snap = snapshot_from_metadata(&meta_with(serde_json::json!({
            "session_mode": "code",
            "exec_tier": "ask",
            "think_level": "high",
            "memory_mode": "off",
            "model_pin": "claude-opus-5",
            "model_pin_provider": "anthropic",
            "project_root": "/tmp/proj",
        })));
        assert_eq!(snap.mode.as_deref(), Some("code"));
        assert_eq!(snap.exec_tier.as_deref(), Some("ask"));
        assert_eq!(snap.think_level.as_deref(), Some("high"));
        assert_eq!(snap.memory_mode.as_deref(), Some("off"));
        assert_eq!(snap.model_pin.as_deref(), Some("claude-opus-5"));
        assert_eq!(snap.model_pin_provider.as_deref(), Some("anthropic"));
        assert_eq!(snap.project_root, None);
        assert_eq!(snap.session_key, "agent:main:main");
        assert_eq!(snap.agent_id, "main");
    }

    /// `null` is how `sessions.patch` clears an override. Reading it as a value
    /// would make a cleared knob render as the string "null" in a pill.
    #[test]
    fn an_explicit_null_reads_as_no_override() {
        let snap = snapshot_from_metadata(&meta_with(serde_json::json!({
            "session_mode": serde_json::Value::Null,
            "exec_tier": serde_json::Value::Null,
            "think_level": serde_json::Value::Null,
        })));
        assert_eq!(snap.mode, None);
        assert_eq!(snap.exec_tier, None);
        assert_eq!(snap.think_level, None);
    }

    #[test]
    fn a_session_with_no_identity_meta_yields_no_overrides() {
        let meta = SessionMetadata {
            key: "agent:main:main".to_string(),
            ..SessionMetadata::default()
        };
        let snap = snapshot_from_metadata(&meta);
        assert_eq!(snap.mode, None);
        assert_eq!(snap.exec_tier, None);
        assert_eq!(snap.think_level, None);
        assert_eq!(snap.memory_mode, None);
        assert_eq!(snap.model_pin, None);
        assert_eq!(snap.project_root, None);
    }

    #[test]
    fn usage_columns_ride_verbatim() {
        let meta = SessionMetadata {
            key: "agent:main:main".to_string(),
            input_tokens: 1_200,
            output_tokens: 340,
            total_tokens: 1_540,
            estimated_cost_usd: 0.0421,
            message_count: 9,
            compaction_count: 2,
            model: Some("gpt-5".to_string()),
            model_provider: Some("openai".to_string()),
            ..SessionMetadata::default()
        };
        let snap = snapshot_from_metadata(&meta);
        assert_eq!(snap.input_tokens, 1_200);
        assert_eq!(snap.output_tokens, 340);
        assert_eq!(snap.total_tokens, 1_540);
        assert!((snap.estimated_cost_usd - 0.0421).abs() < f64::EPSILON);
        assert_eq!(snap.message_count, 9);
        assert_eq!(snap.compaction_count, 2);
        assert_eq!(snap.model.as_deref(), Some("gpt-5"));
        assert_eq!(snap.model_provider.as_deref(), Some("openai"));
    }

    /// Census, enforced against the source rather than a remembered list: every
    /// session-knob constant this crate defines must be read here.
    ///
    /// The defect this guards is the one that put `think_level` on no client
    /// surface at all for as long as it has existed — its two twins were added
    /// to `sessions.list`, it was not, and nothing noticed because a knob with
    /// no reader looks exactly like a knob nobody set.
    #[test]
    fn no_session_knob_constant_is_left_unread() {
        let src = include_str!("session_snapshot.rs");
        // Strip the test module so the constants named in *these* assertions do
        // not satisfy the check by themselves.
        let production = crate::utils::source_scan::production_prefix(src);
        for knob in [
            "MODE_SESSION_KEY",
            "EXEC_TIER_SESSION_KEY",
            "THINK_LEVEL_SESSION_KEY",
            "MEMORY_MODE_SESSION_KEY",
            "MODEL_PIN_SESSION_KEY",
            "PROJECT_ROOT_SESSION_KEY",
        ] {
            assert!(
                production.contains(knob),
                "{knob} is persisted on the session but never read into the snapshot — \
                 a client re-attaching cannot restore it"
            );
        }
    }
}
