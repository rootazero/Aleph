use super::*;
use crate::routing::session_key::SessionKey;

#[test]
fn resolve_accepts_the_documented_spellings() {
    assert_eq!(
        BtwTurn::resolve("/btw what was that config file called?"),
        Some(BtwTurn {
            question: "what was that config file called?".into(),
            promote: false
        })
    );
    // Case-insensitive command, body case preserved verbatim for the model.
    assert_eq!(
        BtwTurn::resolve("/BTW Explain Async/Await").map(|b| b.question),
        Some("Explain Async/Await".into())
    );
    // Telegram's @botname suffix is tolerated.
    assert_eq!(
        BtwTurn::resolve("/btw@MyBot why?").map(|b| b.question),
        Some("why?".into())
    );
    // Newline separator.
    assert_eq!(
        BtwTurn::resolve("/btw\nnext line").map(|b| b.question),
        Some("next line".into())
    );
}

#[test]
fn resolve_rejects_non_btw_and_empty_bodies() {
    assert_eq!(BtwTurn::resolve("hello"), None);
    assert_eq!(BtwTurn::resolve("/help"), None);
    assert_eq!(BtwTurn::resolve("/btwlike this"), None);
    // An empty side question has nowhere to go.
    assert_eq!(BtwTurn::resolve("/btw"), None);
    assert_eq!(BtwTurn::resolve("/btw    "), None);
}

#[test]
fn resolve_recognises_the_promote_verb() {
    let b = BtwTurn::resolve("/btw promote").expect("promote parses");
    assert!(b.promote);
    assert!(b.question.is_empty());
    // "promote" as the first word of a real question is still promote —
    // documented and deliberate; ask "/btw please promote ..." to disambiguate.
    assert!(
        !BtwTurn::resolve("/btw what does promote mean?")
            .expect("q")
            .promote
    );
}

/// The core-side `BtwTurn` is the protocol crate's type, re-exported — not a
/// second struct that happens to spell its fields the same way.
///
/// A type-identity check rather than a text scan, deliberately: the failure
/// this guards against is someone re-adding `struct BtwTurn` to
/// `gateway::btw` (shadowing the `pub use`) so that core resolves side
/// questions through one function and thin clients through another. A local
/// struct makes the two `let` bindings below stop compiling; a text scan
/// would only prove the spelling changed.
#[test]
fn the_core_side_name_is_the_protocol_crate_s_type() {
    let from_core: BtwTurn = BtwTurn::resolve("/btw why?").expect("resolves");
    let as_protocol: aleph_protocol::btw::BtwTurn = from_core;
    assert_eq!(as_protocol.question, "why?");

    // And the other direction, so neither name can become an alias of a
    // conversion rather than of the same type.
    let from_protocol: aleph_protocol::btw::BtwTurn =
        aleph_protocol::btw::BtwTurn::resolve("/btw promote").expect("resolves");
    let as_core: BtwTurn = from_protocol;
    assert!(as_core.promote);
}

#[test]
fn a_side_answer_is_marked_so_it_reads_as_a_side_answer() {
    let out = super::format_side_answer("the file is config.toml");
    assert!(out.starts_with("💬 "), "got: {out}");
    assert!(out.contains("the file is config.toml"));
}

#[test]
fn the_side_key_is_derived_from_the_main_key_including_its_epoch() {
    let main = SessionKey::main("assistant");
    let bumped = main.with_epoch(1);

    let a = side_key_for(&main);
    let b = side_key_for(&main);
    let c = side_key_for(&bumped);

    // Deterministic: same main key, same side key. This is what gives the
    // side thread its memory.
    assert_eq!(a.to_key_string(), b.to_key_string());
    // Epoch-inclusive: /new bumps the epoch, so the side thread starts empty
    // by construction rather than by anyone remembering to clear it.
    assert_ne!(a.to_key_string(), c.to_key_string());
    assert!(matches!(a, SessionKey::Ephemeral { .. }));
    // Agent identity is preserved so partition/visibility predicates still work.
    assert_eq!(a.agent_id(), main.agent_id());
}

// ---------------------------------------------------------------------------
// Incremental seeding
// ---------------------------------------------------------------------------

mod seeding {
    use std::collections::HashMap;
    use std::sync::Arc;

    use crate::agents::subagent_spawner::fork::ForkBudget;
    use crate::gateway::btw::seed::{ensure_seeded, interpret_cursor, SeedOutcome};
    use crate::gateway::btw::side_key_for;
    use crate::gateway::session_store::SessionStore;
    use crate::session::events::{
        MessageContent, RunOutcome, SessionEvent, ToolOutput, TurnTrigger,
    };
    use crate::session::in_process::InProcessActorSessionService;
    use crate::session::service::{SessionId, SessionService};
    use crate::session::store::{migrate_add_session_events, SessionEventStore, SqliteEventStore};

    /// A real event log on an in-memory SQLite connection — the same fixture
    /// `subagent_spawner`'s own fork tests build, so what these assert about
    /// copying is what production does rather than what a stub agreed to.
    fn in_memory_session_service() -> Arc<dyn SessionService> {
        let conn = rusqlite::Connection::open_in_memory().expect("in-memory sqlite");
        migrate_add_session_events(&conn).expect("migrate session_events");
        let store: Arc<dyn SessionEventStore> = Arc::new(SqliteEventStore::new(conn));
        Arc::new(InProcessActorSessionService::new(store))
    }

    /// The cursor's home. Returned together with its `TempDir`, which must
    /// outlive the test body or the SQLite file goes away underneath it.
    fn in_memory_session_store() -> (Arc<dyn SessionStore>, tempfile::TempDir) {
        crate::builtin_tools::agent_manage::test_utils::session_store()
    }

    /// Both services are per-test, so every test may use the same pair of keys
    /// and still be fully isolated. The side key comes from the production
    /// derivation rather than a literal.
    fn keys() -> (SessionId, SessionId) {
        let main = SessionId::main("main");
        let side = side_key_for(&main);
        (main, side)
    }

    /// No run attribution — equivalent to a single-user install, where
    /// `scope_from_metadata` yields `None` and the row is owner-adopted.
    fn no_attribution() -> HashMap<String, String> {
        HashMap::new()
    }

    fn content(text: &str) -> MessageContent {
        MessageContent {
            text: text.to_string(),
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        }
    }

    async fn emit(session: &dyn SessionService, id: &SessionId, event: SessionEvent) {
        session.emit_event(id, event).await.expect("emit");
    }

    async fn turn_started(session: &dyn SessionService, id: &SessionId) -> uuid::Uuid {
        let turn_id = uuid::Uuid::new_v4();
        emit(
            session,
            id,
            SessionEvent::TurnStarted {
                turn_id,
                trigger: TurnTrigger::UserMessage,
                at: 0,
            },
        )
        .await;
        turn_id
    }

    async fn user(session: &dyn SessionService, id: &SessionId, turn_id: uuid::Uuid, text: &str) {
        emit(
            session,
            id,
            SessionEvent::UserMessage {
                turn_id,
                content: content(text),
                at: 0,
                synthetic: false,
                author_user_id: None,
            },
        )
        .await;
    }

    async fn assistant(
        session: &dyn SessionService,
        id: &SessionId,
        turn_id: uuid::Uuid,
        text: &str,
    ) {
        emit(
            session,
            id,
            SessionEvent::AssistantMessage {
                turn_id,
                content: content(text),
                usage: None,
                at: 0,
                model: None,
                model_provider: None,
                model_generation: None,
            },
        )
        .await;
    }

    async fn tool_call(
        session: &dyn SessionService,
        id: &SessionId,
        turn_id: uuid::Uuid,
        call_id: &str,
    ) {
        emit(
            session,
            id,
            SessionEvent::ToolCallRequested {
                identity: None,
                turn_id,
                call_id: call_id.to_string(),
                name: "bash".to_string(),
                input: serde_json::json!({}),
                at: 0,
            },
        )
        .await;
    }

    async fn tool_result(
        session: &dyn SessionService,
        id: &SessionId,
        turn_id: uuid::Uuid,
        call_id: &str,
        body: &str,
    ) {
        emit(
            session,
            id,
            SessionEvent::ToolResult {
                turn_id,
                call_id: call_id.to_string(),
                output: ToolOutput {
                    value: serde_json::Value::String(body.to_string()),
                    metadata: Default::default(),
                },
                at: 0,
            },
        )
        .await;
    }

    /// The marker that ends a run — and therefore, per `TurnStarted`'s own
    /// doc, the marker that proves its last turn is over.
    async fn run_finished(session: &dyn SessionService, id: &SessionId) {
        emit(
            session,
            id,
            SessionEvent::RunFinished {
                run_id: uuid::Uuid::new_v4().to_string(),
                outcome: RunOutcome::Completed,
                at: 0,
            },
        )
        .await;
    }

    /// Append one *settled* turn, framed the way production frames it:
    /// `harness_bridge::session_seed` opens every user turn with
    /// `TurnStarted`, and `harness_bridge::runner_impl` closes every run with
    /// `RunFinished` on the completed, cancelled and errored paths alike.
    /// Seeding cuts on those markers, so a fixture without them would be
    /// asserting against a log shape production never produces.
    async fn append_closed_turn(
        session: &dyn SessionService,
        id: &SessionId,
        ask: &str,
        answer: &str,
    ) {
        let turn_id = turn_started(session, id).await;
        user(session, id, turn_id, ask).await;
        assistant(session, id, turn_id, answer).await;
        run_finished(session, id).await;
    }

    async fn transcript_text(session: &dyn SessionService, id: &SessionId) -> String {
        session
            .get_events(id, None, None)
            .await
            .expect("read side log")
            .iter()
            .map(|r| serde_json::to_string(&r.event).unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn budget() -> ForkBudget {
        ForkBudget {
            max_turns: Some(10),
            max_chars: 100_000,
        }
    }

    mod fork_results {
        use super::*;
        use crate::agents::subagent_spawner::fork;
        use crate::context::compact::request::RequestHistory;
        use crate::session::events::{ToolResultSource, ToolSourceGap};
        use crate::session::service::RawStoreAccess;
        use crate::tools::result_store::{install_test_tool_result_store, ToolResultStore};

        fn blobs(id: &SessionId) -> Arc<ToolResultStore> {
            ToolResultStore::for_session(&install_test_tool_result_store(), id.to_key_string())
        }

        async fn interaction(
            session: &dyn SessionService,
            id: &SessionId,
            call: &str,
            output: ToolOutput,
        ) {
            let turn_id = turn_started(session, id).await;
            user(session, id, turn_id, "check result").await;
            let mut message = content("");
            message
                .blocks
                .push(serde_json::json!({"type":"tool_use", "name":"bash", "id":call, "input":{}}));
            emit(
                session,
                id,
                SessionEvent::AssistantMessage {
                    turn_id,
                    content: message,
                    usage: None,
                    at: 0,
                    model: None,
                    model_provider: None,
                    model_generation: None,
                },
            )
            .await;
            tool_call(session, id, turn_id, call).await;
            emit(
                session,
                id,
                SessionEvent::ToolResult {
                    turn_id,
                    call_id: call.into(),
                    output,
                    at: 0,
                },
            )
            .await;
            assistant(session, id, turn_id, "done").await;
            run_finished(session, id).await;
        }

        fn archived(
            parent: &ToolResultStore,
            call: &str,
            original: &str,
            visible: &str,
        ) -> ToolOutput {
            let raw = parent.archive_raw(call, "bash", original).unwrap();
            let mut output = ToolOutput {
                value: visible.into(),
                metadata: Default::default(),
            };
            output.metadata.source = Some(ToolResultSource::Archived(raw));
            output
        }

        async fn request(session: &dyn SessionService, id: &SessionId) -> String {
            let history = RequestHistory::load(session, None, id).await.unwrap();
            serde_json::to_string(&history.render().0).unwrap()
        }

        #[tokio::test]
        async fn cold_and_warm_seeds_keep_only_visible_results_after_parent_clear() {
            let service = in_memory_session_service();
            let session = service.as_ref();
            let (store, _tmp) = in_memory_session_store();
            let main = SessionId::main(uuid::Uuid::new_v4().to_string());
            let side = side_key_for(&main);
            let parent = blobs(&main);
            let child = blobs(&side);
            let whole = archived(&parent, "whole", "exact output", "exact output");
            let Some(ToolResultSource::Archived(original)) = whole.metadata.source.clone() else {
                unreachable!()
            };
            interaction(session, &main, "whole", whole).await;
            ensure_seeded(
                session,
                store.as_ref(),
                &main,
                &side,
                &no_attribution(),
                &budget(),
            )
            .await
            .unwrap();
            assert!(request(session, &side).await.contains("exact output"));
            interaction(
                session,
                &main,
                "cut",
                archived(
                    &parent,
                    "cut",
                    "hidden prefix limited excerpt hidden tail",
                    "limited excerpt",
                ),
            )
            .await;
            let mut linked = archived(&parent, "linked", "public text", "public text");
            linked.metadata.linked_sources.push(
                parent
                    .archive_raw("linked", "bash", "offloaded secret")
                    .unwrap(),
            );
            interaction(session, &main, "linked", linked).await;
            let parent_request = request(session, &main).await;
            assert!(parent_request.contains("hidden prefix limited excerpt hidden tail"));
            assert!(
                parent_request.contains("public text")
                    && parent_request.contains("offloaded secret")
            );
            ensure_seeded(
                session,
                store.as_ref(),
                &main,
                &side,
                &no_attribution(),
                &budget(),
            )
            .await
            .unwrap();
            session
                .raw_store(RawStoreAccess(()))
                .unwrap()
                .retire_from(&main, 1)
                .await
                .unwrap();
            parent.delete_session_raw().unwrap();
            assert!(parent.read_raw(&original).is_err());
            let projected = request(session, &side).await;
            for visible in ["exact output", "limited excerpt", "public text"] {
                assert!(projected.contains(visible), "{projected}");
            }
            assert_eq!(projected.matches("Fork preview only").count(), 2);
            for hidden in ["hidden prefix", "hidden tail", "offloaded secret"] {
                assert!(!projected.contains(hidden));
            }
            let raw = session.raw_snapshot(&side).await.unwrap();
            for row in &raw.events {
                let SessionEvent::ToolResult {
                    output, call_id, ..
                } = &row.event
                else {
                    continue;
                };
                assert!(output.metadata.linked_sources.is_empty());
                if call_id == "whole" {
                    let Some(ToolResultSource::Archived(copy)) = &output.metadata.source else {
                        panic!("missing child source")
                    };
                    assert_ne!(copy.digest, original.digest);
                    assert_eq!(child.read_raw(copy).unwrap(), "exact output");
                } else {
                    assert!(raw.gaps.contains(&(row.seq, row.seq)));
                    assert_eq!(
                        output.metadata.source,
                        Some(ToolResultSource::Gap(ToolSourceGap::ForkPreview))
                    );
                }
            }
        }

        #[tokio::test]
        async fn fork_rejects_empty_unrelated_and_spliced_previews_in_child_events_and_requests() {
            let service = in_memory_session_service();
            let session = service.as_ref();
            let main = SessionId::main(uuid::Uuid::new_v4().to_string());
            let child = SessionId::main(uuid::Uuid::new_v4().to_string());
            let parent = blobs(&main);
            let original = "first part omitted last part";
            let cases = [
                ("empty", ""),
                ("unrelated", "limited excerpt"),
                ("spliced", "first part last part"),
            ];
            for (call, display) in cases {
                interaction(
                    session,
                    &main,
                    call,
                    archived(&parent, call, original, display),
                )
                .await;
            }
            let parent_request = request(session, &main).await;
            assert_eq!(parent_request.matches(original).count(), cases.len());
            let snapshot = fork::snapshot(session, &main).await.unwrap();
            fork::seed(session, &main, &child, &snapshot, &budget())
                .await
                .unwrap();
            let projected = request(session, &child).await;
            let stored = transcript_text(session, &child).await;
            for (_, display) in cases.iter().filter(|(_, text)| !text.is_empty()) {
                assert!(!parent_request.contains(*display));
                assert!(!projected.contains(*display) && !stored.contains(*display));
            }
            assert!(!projected.contains(original) && !stored.contains(original));
            assert!(!projected.contains("Fork preview only"));
            assert_eq!(
                projected.matches("Original unavailable").count(),
                cases.len()
            );
            let rows = session.get_events(&child, None, None).await.unwrap();
            let mut rejected = 0;
            for row in rows {
                if let SessionEvent::ToolResult { output, .. } = row.event {
                    assert!(output.value.is_null());
                    assert_eq!(
                        output.metadata.source,
                        Some(ToolResultSource::Gap(ToolSourceGap::Unavailable))
                    );
                    rejected += 1;
                }
            }
            assert_eq!(rejected, cases.len());
        }

        #[tokio::test]
        async fn fork_rechecks_live_pair_and_rejects_wrong_missing_and_protected_sources() {
            let service = in_memory_session_service();
            let session = service.as_ref();
            let main = SessionId::main(uuid::Uuid::new_v4().to_string());
            let parent = blobs(&main);
            let other = SessionId::main(uuid::Uuid::new_v4().to_string());
            let child = SessionId::main(uuid::Uuid::new_v4().to_string());
            interaction(
                session,
                &main,
                "ok",
                archived(&parent, "ok", "surviving output", "surviving output"),
            )
            .await;
            interaction(
                session,
                &main,
                "wrong",
                archived(&parent, "another", "wrong value", "wrong value"),
            )
            .await;
            interaction(
                session,
                &main,
                "foreign",
                archived(&blobs(&other), "foreign", "foreign value", "foreign value"),
            )
            .await;
            let missing = archived(&parent, "missing", "missing value", "missing value");
            if let Some(ToolResultSource::Archived(raw)) = &missing.metadata.source {
                parent.delete_raw(raw).unwrap();
            }
            interaction(session, &main, "missing", missing).await;
            let mut protected = ToolOutput {
                value: "private value".into(),
                metadata: Default::default(),
            };
            protected.metadata.source_gap(ToolSourceGap::Protected);
            interaction(session, &main, "private", protected).await;
            let snapshot = fork::snapshot(session, &main).await.unwrap();
            fork::seed(session, &main, &child, &snapshot, &budget())
                .await
                .unwrap();
            let projected = request(session, &child).await;
            assert!(projected.contains("surviving output"));
            assert_eq!(projected.matches("Original unavailable").count(), 4);
            for hidden in [
                "wrong value",
                "foreign value",
                "missing value",
                "private value",
            ] {
                assert!(!projected.contains(hidden));
            }
            // Even a valid source and an unchanged call id do not authorize
            // a different selected request at the same ordinal.
            let mut changed = snapshot.as_ref().clone();
            for row in &mut changed {
                if let SessionEvent::ToolCallRequested { input, .. } = &mut row.event {
                    *input = serde_json::json!({"changed": true});
                }
            }
            let mismatch = SessionId::main(uuid::Uuid::new_v4().to_string());
            fork::seed(session, &main, &mismatch, &changed, &budget())
                .await
                .unwrap();
            assert!(!request(session, &mismatch)
                .await
                .contains("surviving output"));
            session
                .raw_store(RawStoreAccess(()))
                .unwrap()
                .retire_from(&main, 1)
                .await
                .unwrap();
            fork::seed(session, &main, &other, &snapshot, &budget())
                .await
                .unwrap();
            assert!(!request(session, &other).await.contains("surviving output"));
        }

        #[tokio::test]
        async fn tool_cannot_issue_a_fork_preview() {
            let mut output = ToolOutput {
                value: "injected".into(),
                metadata: Default::default(),
            };
            output.metadata.source_gap(ToolSourceGap::ForkPreview);
            let (result, _) = crate::tools::result_processing::with_result_source(
                None,
                "main",
                "id",
                "bash",
                async { (Ok(output), None) },
            )
            .await;
            assert_eq!(
                result.unwrap().metadata.source,
                Some(ToolResultSource::Gap(ToolSourceGap::Unbound))
            );
        }
    }

    #[tokio::test]
    async fn seeding_twice_does_not_duplicate_the_main_prefix() {
        let session = in_memory_session_service();
        let (store, _tmp) = in_memory_session_store();
        let (main, side) = keys();

        append_closed_turn(session.as_ref(), &main, "first user turn", "first answer").await;

        let a = ensure_seeded(
            session.as_ref(),
            store.as_ref(),
            &main,
            &side,
            &no_attribution(),
            &budget(),
        )
        .await
        .expect("first seed");
        assert!(
            a.events_added > 0,
            "the first seed must carry the transcript"
        );
        assert!(
            a.cursor.is_some(),
            "a seed that carried must leave a cursor"
        );

        // Nothing new settled on the main session in between.
        let b = ensure_seeded(
            session.as_ref(),
            store.as_ref(),
            &main,
            &side,
            &no_attribution(),
            &budget(),
        )
        .await
        .expect("second seed");

        // The transcript is asserted before the receipt on purpose: it is the
        // ground truth, and a receipt that agreed with a doubled transcript
        // would be the more expensive of the two failures.
        let text = transcript_text(session.as_ref(), &side).await;
        assert_eq!(
            text.matches("first user turn").count(),
            1,
            "the main prefix appears twice — the side transcript is doubling"
        );
        assert_eq!(
            b,
            SeedOutcome {
                events_added: 0,
                cursor: a.cursor,
            },
            "a second seed with no new turns must be a no-op that keeps the cursor"
        );
    }

    async fn tracked_child(
        session: &dyn SessionService,
        id: &SessionId,
        turn_id: uuid::Uuid,
        call_id: &str,
    ) {
        use crate::session::tool_execution::ToolExecutionKey;

        session
            .emit_batch(
                id,
                vec![
                    SessionEvent::ToolCallRequested {
                        turn_id,
                        call_id: call_id.into(),
                        name: "mcp_child".into(),
                        input: serde_json::Value::Null,
                        identity: None,
                        at: 0,
                    },
                    SessionEvent::ToolExecutionTracked {
                        key: ToolExecutionKey {
                            turn_id,
                            call_id: call_id.into(),
                        },
                        parent: Some(ToolExecutionKey {
                            turn_id,
                            call_id: "parent".into(),
                        }),
                        operation_owner_user_id: None,
                        at: 0,
                    },
                ],
                None,
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn seeding_carries_only_what_closed_since_the_cursor() {
        let session = in_memory_session_service();
        let (store, _tmp) = in_memory_session_store();
        let (main, side) = keys();

        let first = turn_started(session.as_ref(), &main).await;
        user(session.as_ref(), &main, first, "turn one").await;
        tracked_child(session.as_ref(), &main, first, "late-child").await;
        assistant(session.as_ref(), &main, first, "answer one").await;
        run_finished(session.as_ref(), &main).await;
        let a = ensure_seeded(
            session.as_ref(),
            store.as_ref(),
            &main,
            &side,
            &no_attribution(),
            &budget(),
        )
        .await
        .expect("first seed");
        assert!(
            a.cursor.is_some(),
            "the first child's tracking row is before the cursor"
        );

        let second = turn_started(session.as_ref(), &main).await;
        user(session.as_ref(), &main, second, "turn two").await;
        tracked_child(session.as_ref(), &main, first, "another-child").await;
        tool_result(
            session.as_ref(),
            &main,
            first,
            "late-child",
            "private late reply",
        )
        .await;
        tool_result(
            session.as_ref(),
            &main,
            first,
            "another-child",
            "another private reply",
        )
        .await;
        tool_call(session.as_ref(), &main, second, "legacy-visible").await;
        tool_result(
            session.as_ref(),
            &main,
            second,
            "legacy-visible",
            "visible reply",
        )
        .await;
        assistant(session.as_ref(), &main, second, "answer two").await;
        run_finished(session.as_ref(), &main).await;
        let b = ensure_seeded(
            session.as_ref(),
            store.as_ref(),
            &main,
            &side,
            &no_attribution(),
            &budget(),
        )
        .await
        .expect("delta seed");

        assert!(b.events_added > 0, "the new turn must be carried");
        assert!(
            b.cursor > a.cursor,
            "carrying a new turn must advance the cursor: {:?} -> {:?}",
            a.cursor,
            b.cursor
        );
        let text = transcript_text(session.as_ref(), &side).await;
        assert_eq!(text.matches("turn one").count(), 1);
        assert_eq!(text.matches("turn two").count(), 1);
        assert_eq!(text.matches("visible reply").count(), 1);
        for hidden in [
            "late-child",
            "another-child",
            "private late reply",
            "another private reply",
        ] {
            assert!(
                !text.contains(hidden),
                "internal call leaked into the side history: {hidden}"
            );
        }
    }

    /// Provenance is a claim about how many forks happened, and exactly one
    /// did. Re-marking on every top-up would tell the classification that
    /// reads this marker that the side session was forked N times.
    ///
    /// This pins the **top-up** path. It deliberately does not cover the
    /// window described in the module doc, where a cold seed whose cursor
    /// write is lost re-enters the cold arm and emits a second marker — that
    /// is a real gap, stated there rather than pinned here.
    #[tokio::test]
    async fn the_fork_marker_is_emitted_once_however_many_top_ups_follow() {
        let session = in_memory_session_service();
        let (store, _tmp) = in_memory_session_store();
        let (main, side) = keys();

        for i in 0..3 {
            append_closed_turn(session.as_ref(), &main, &format!("ask {i}"), "answer").await;
            ensure_seeded(
                session.as_ref(),
                store.as_ref(),
                &main,
                &side,
                &no_attribution(),
                &budget(),
            )
            .await
            .expect("seed");
        }

        let marks = session
            .get_events(&side, None, None)
            .await
            .expect("read side log")
            .iter()
            .filter(|r| matches!(r.event, SessionEvent::SessionForked { .. }))
            .count();
        assert_eq!(marks, 1, "the side session claims {marks} forks");
    }

    /// The cold arm is reachable twice: a lost cursor write leaves the cursor
    /// `None` while the side transcript already holds the prefix, and the next
    /// question re-enters it. The prefix does duplicate in that window — that
    /// is stated in the module doc and deliberately not fixed — but the marker
    /// must not, because it is a count of how many forks happened and the
    /// answer is still one.
    #[tokio::test]
    async fn a_lost_cursor_write_does_not_make_the_side_session_claim_two_forks() {
        let session = in_memory_session_service();
        let (store, _tmp) = in_memory_session_store();
        let (main, side) = keys();

        append_closed_turn(session.as_ref(), &main, "the prefix", "the answer").await;
        let first = ensure_seeded(
            session.as_ref(),
            store.as_ref(),
            &main,
            &side,
            &no_attribution(),
            &budget(),
        )
        .await
        .expect("cold seed");
        assert!(first.cursor.is_some());

        // Exactly what a crash between the copy and the cursor write leaves
        // behind: the transcript is carried, the cursor is not. A `null` is
        // how this bag clears a key, and `interpret_cursor` reads it as
        // absent — the same state a failed `patch_session` would leave.
        let mut bag = serde_json::Map::new();
        bag.insert(
            crate::gateway::btw::seed::CURSOR_KEY.to_string(),
            serde_json::Value::Null,
        );
        store
            .patch_session(
                &side,
                &crate::gateway::session_store::types::SessionPatch {
                    metadata: Some(serde_json::Value::Object(bag)),
                    ..Default::default()
                },
            )
            .await
            .expect("clear the cursor");

        ensure_seeded(
            session.as_ref(),
            store.as_ref(),
            &main,
            &side,
            &no_attribution(),
            &budget(),
        )
        .await
        .expect("cold seed again");

        let marks = session
            .get_events(&side, None, None)
            .await
            .expect("read side log")
            .iter()
            .filter(|r| matches!(r.event, SessionEvent::SessionForked { .. }))
            .count();
        assert_eq!(
            marks, 1,
            "the side session claims {marks} forks after one fork and one retry"
        );
    }

    /// A turn holding an unresolved tool call is left behind — it is not over,
    /// and neither of the markers that would prove it over has landed.
    #[tokio::test]
    async fn an_open_trailing_turn_is_carried_whole_once_it_closes() {
        let session = in_memory_session_service();
        let (store, _tmp) = in_memory_session_store();
        let (main, side) = keys();

        append_closed_turn(session.as_ref(), &main, "closed ask", "closed answer").await;

        // The model asked for a tool and no result exists yet.
        let open_turn = turn_started(session.as_ref(), &main).await;
        user(session.as_ref(), &main, open_turn, "still in flight").await;
        tool_call(session.as_ref(), &main, open_turn, "c-open").await;

        let cold = ensure_seeded(
            session.as_ref(),
            store.as_ref(),
            &main,
            &side,
            &no_attribution(),
            &budget(),
        )
        .await
        .expect("cold seed");
        assert_eq!(
            transcript_text(session.as_ref(), &side)
                .await
                .matches("still in flight")
                .count(),
            0,
            "a turn with an unresolved call must not be carried while it is open"
        );

        tool_result(session.as_ref(), &main, open_turn, "c-open", "tool output").await;
        assistant(session.as_ref(), &main, open_turn, "landed at last").await;
        run_finished(session.as_ref(), &main).await;

        let b = ensure_seeded(
            session.as_ref(),
            store.as_ref(),
            &main,
            &side,
            &no_attribution(),
            &budget(),
        )
        .await
        .expect("delta seed");
        assert!(b.events_added > 0, "the turn that closed must be carried");
        assert!(b.cursor > cold.cursor, "the cursor must step past it now");

        let text = transcript_text(session.as_ref(), &side).await;
        for fragment in ["still in flight", "tool output", "landed at last"] {
            assert_eq!(
                text.matches(fragment).count(),
                1,
                "`{fragment}` must arrive exactly once"
            );
        }
        // Carried whole and in order: a tool result that outran its request
        // would be an HTTP 400 on the side agent's first call.
        assert!(
            text.find("still in flight") < text.find("tool output")
                && text.find("tool output") < text.find("landed at last"),
            "the turn arrived out of order: {text}"
        );
    }

    /// The case `fork::plan`'s snapshot predicate gets wrong on its own.
    ///
    /// Between an `AssistantMessage` and the next `ToolCallRequested` a live
    /// multi-step turn has **no outstanding tool call**, so `open_calls
    /// .is_empty()` reads it as closed. Cutting there carries half the turn,
    /// lets the side thread append its own exchange, and carries the other
    /// half next time — one main turn in two places with foreign content
    /// wedged between them. Asking a side question while the main run works is
    /// the premise of the feature, so this is the ordinary path, not an edge.
    #[tokio::test]
    async fn a_multi_step_main_turn_is_never_split_across_two_deltas() {
        let session = in_memory_session_service();
        let (store, _tmp) = in_memory_session_store();
        let (main, side) = keys();

        // A settled turn first, so the side session has a cursor and the
        // second seed exercises the warm arm.
        append_closed_turn(session.as_ref(), &main, "earlier ask", "earlier answer").await;
        ensure_seeded(
            session.as_ref(),
            store.as_ref(),
            &main,
            &side,
            &no_attribution(),
            &budget(),
        )
        .await
        .expect("cold seed");

        // Main is mid-run, momentarily between steps: it has spoken but not
        // yet reached for its next tool.
        let live = turn_started(session.as_ref(), &main).await;
        user(session.as_ref(), &main, live, "multi step ask").await;
        assistant(session.as_ref(), &main, live, "thinking out loud").await;

        let a = ensure_seeded(
            session.as_ref(),
            store.as_ref(),
            &main,
            &side,
            &no_attribution(),
            &budget(),
        )
        .await
        .expect("mid-run seed");
        assert_eq!(
            a.events_added, 0,
            "an unfinished main turn must not be carried in halves"
        );

        // The side thread now has its own exchange. Anything carried later
        // lands after this, so a split turn would straddle it.
        let side_turn = turn_started(session.as_ref(), &side).await;
        user(session.as_ref(), &side, side_turn, "SIDE QUESTION").await;
        assistant(session.as_ref(), &side, side_turn, "SIDE ANSWER").await;

        // Main finishes the turn it was in the middle of.
        tool_call(session.as_ref(), &main, live, "c-live").await;
        tool_result(session.as_ref(), &main, live, "c-live", "step output").await;
        assistant(session.as_ref(), &main, live, "final word").await;
        run_finished(session.as_ref(), &main).await;

        let b = ensure_seeded(
            session.as_ref(),
            store.as_ref(),
            &main,
            &side,
            &no_attribution(),
            &budget(),
        )
        .await
        .expect("settled seed");
        assert!(b.events_added > 0, "the settled turn must be carried");

        let text = transcript_text(session.as_ref(), &side).await;
        let side_q = text.find("SIDE QUESTION").expect("side question present");
        for fragment in [
            "multi step ask",
            "thinking out loud",
            "step output",
            "final word",
        ] {
            assert_eq!(
                text.matches(fragment).count(),
                1,
                "`{fragment}` must appear exactly once"
            );
            assert!(
                text.find(fragment).expect("present") > side_q,
                "`{fragment}` landed before the side thread's own exchange — \
                 the main turn was split around it"
            );
        }
    }

    /// Concurrent side questions on one side session must queue, not
    /// interleave. Without the seeding lock every racer reads the same cursor,
    /// copies the same delta, and writes the same cursor back: the delta lands
    /// N times, the resulting state looks healthy, and nothing ever repeats or
    /// self-heals.
    ///
    /// `patch_session`'s own critical section does not cover this — it makes
    /// the *metadata document*'s read-modify-write atomic, not
    /// `ensure_seeded`'s read → copy → write.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_side_questions_do_not_double_the_delta() {
        let session = in_memory_session_service();
        let (store, _tmp) = in_memory_session_store();
        let (main, side) = keys();

        append_closed_turn(
            session.as_ref(),
            &main,
            "contested turn",
            "contested answer",
        )
        .await;

        let racers: Vec<_> = (0..8)
            .map(|_| {
                let session = Arc::clone(&session);
                let store = Arc::clone(&store);
                let main = main.clone();
                let side = side.clone();
                tokio::spawn(async move {
                    ensure_seeded(
                        session.as_ref(),
                        store.as_ref(),
                        &main,
                        &side,
                        &no_attribution(),
                        &budget(),
                    )
                    .await
                    .expect("concurrent seed")
                })
            })
            .collect();

        let mut carried = 0usize;
        for racer in racers {
            let outcome = racer.await.expect("task joined");
            if outcome.events_added > 0 {
                carried += 1;
            }
        }

        let text = transcript_text(session.as_ref(), &side).await;
        assert_eq!(
            text.matches("contested turn").count(),
            1,
            "the delta was copied more than once — concurrent seeds interleaved"
        );
        assert_eq!(carried, 1, "exactly one racer should report having carried");
    }

    /// A stored value this code cannot interpret has not said "no cursor".
    /// Reading it as an absence re-seeds the whole prefix, which is the
    /// doubling this module exists to prevent — so it must be an error.
    #[test]
    fn an_uninterpretable_cursor_refuses_rather_than_reading_as_absent() {
        assert_eq!(
            interpret_cursor(None).expect("absence is not an error"),
            None,
            "a side session with no cursor yet reads as absent"
        );
        assert_eq!(
            interpret_cursor(Some(&serde_json::Value::Null)).expect("null is not an error"),
            None,
            "both stores merge this bag key-by-key, nulls included"
        );
        assert_eq!(
            interpret_cursor(Some(&serde_json::json!(42u64))).expect("a seq reads back"),
            Some(42)
        );
        assert!(
            interpret_cursor(Some(&serde_json::json!("not-a-seq"))).is_err(),
            "a value of the wrong shape must be an error, never `None`"
        );
    }
}
