use super::*;
use crate::gateway::session_store::types::MessageRecord;
use crate::memory::session_compactor::SessionCompactorConfig;
use crate::session::events::{MessageContent, SessionEvent, SessionEventRecord};
use crate::session::projection::{project_row, row_id};
use crate::utils::paths::IsolatedAlephHome;
use serde_json::json;

const CHAT: &str = "agent:main:main";

fn message(seq: u64, role: &str, text: &str) -> SessionEventRecord {
    let content = MessageContent {
        text: text.into(),
        blocks: vec![],
        thinking: None,
        thinking_signature: None,
    };
    let turn_id = uuid::Uuid::nil();
    let event = match role {
        "user" => SessionEvent::UserMessage {
            turn_id,
            content,
            at: 0,
            synthetic: false,
            author_user_id: Some("alice".into()),
        },
        "assistant" => SessionEvent::AssistantMessage {
            turn_id,
            content,
            at: 0,
            usage: None,
            model: None,
            model_provider: None,
            model_generation: None,
        },
        "system" => SessionEvent::SystemMessage {
            turn_id,
            content: text.into(),
            at: 0,
        },
        _ => panic!("unexpected fixture role"),
    };
    SessionEventRecord {
        seq,
        event,
        created_at_ms: 0,
    }
}

fn record(source: &SessionEventRecord) -> MessageRecord {
    let row = project_row(&source.event).unwrap();
    MessageRecord {
        id: row_id(CHAT, source.seq),
        role: row.role,
        content: row.text,
        timestamp: 0,
        metadata: row.author_user_id.map(|id| json!({"author_user_id": id})),
        input_tokens: 0,
        output_tokens: 0,
        tool_call_id: row.tool_call_id,
        tool_name: row.tool_name,
    }
}

fn ids(rows: &[TransferRow]) -> Vec<&str> {
    rows.iter().map(|m| m.id.as_str()).collect()
}

#[test]
fn transfer_is_ordered_and_scoped() {
    let _home = IsolatedAlephHome::new();
    let mut events = Vec::new();
    for turn in 0..10 {
        let question = if turn < 2 {
            "再试一次".to_owned()
        } else {
            format!("question {turn}")
        };
        events.push(message(2 * turn + 1, "user", &question));
        events.push(message(
            2 * turn + 2,
            "assistant",
            &format!("answer {turn}"),
        ));
    }
    events.extend([
        message(21, "assistant", "已授权转述"),
        message(22, "user", "ATTACHMENT_SENTINEL"),
        message(23, "assistant", "可见部分 MIXED_SENTINEL"),
        message(24, "system", "OLD_SUMMARY_SENTINEL"),
        message(25, "user", "HIDDEN_SENTINEL"),
        message(26, "assistant", "PRIVATE_SENTINEL"),
    ]);
    if let SessionEvent::UserMessage { synthetic, .. } = &mut events[24].event {
        *synthetic = true;
    }
    if let SessionEvent::AssistantMessage { content, .. } = &mut events[20].event {
        content.thinking = Some("THINKING_SENTINEL".into());
        content
            .blocks
            .push(json!({"type":"tool_use", "input":"RAW_TOOL_SENTINEL"}));
    }
    let mut rows: Vec<_> = events.iter().map(record).collect();
    for (seq, name) in [(27, Some("read".into())), (28, None)] {
        rows.push(MessageRecord {
            id: row_id(CHAT, seq),
            role: "tool".into(),
            content: "RAW_TOOL_SENTINEL".into(),
            tool_call_id: Some("call".into()),
            tool_name: name,
            ..rows[0].clone()
        });
    }
    let access = TransferAccess {
        session_key: CHAT,
        target_agent: "next",
        source: &|_, seq| events.iter().find(|event| event.seq == seq),
        decide: &|target, source| match (target, source.seq) {
            ("next", 22) => TransferDecision::Restricted("alice"),
            ("next", 23) => TransferDecision::Restricted("main"),
            (_, 26) => TransferDecision::Omit,
            ("next", _) if matches!(source.event, SessionEvent::UserMessage { .. }) => {
                TransferDecision::Share("alice")
            }
            ("next", _) => TransferDecision::Share("main"),
            _ => TransferDecision::Omit,
        },
    };
    let projected = project_for_agent(&rows, &access);
    let expected_visible_ids: Vec<_> = (1..=23).map(|seq| row_id(CHAT, seq)).collect();
    assert_eq!(ids(&projected), expected_visible_ids);
    assert_eq!(projected.iter().filter(|m| m.text == "再试一次").count(), 2);
    assert!(!projected
        .iter()
        .any(|m| m.text.contains("RAW_TOOL_SENTINEL")));
    assert!(!projected.iter().any(|m| m.text.contains("SENTINEL")));
    assert_eq!(projected[0].author, "alice");
    assert_eq!(projected[20].author, "main");
    assert_eq!(projected[20].text, "已授权转述");
    assert_eq!(projected[21].text, "[内容受限]");
    assert_eq!(projected[22].text, "[内容受限]");
    let paged: Vec<_> = rows
        .chunks(7)
        .flat_map(|page| project_for_agent(page, &access))
        .collect();
    assert_eq!(paged, projected);
    let denied = TransferAccess {
        target_agent: "other",
        ..access
    };
    assert!(project_for_agent(&rows, &denied).is_empty());
}

#[test]
fn transfer_requires_the_original_event_and_author() {
    let _home = IsolatedAlephHome::new();
    let source = message(1, "user", "original");
    let row = record(&source);
    let access = TransferAccess {
        session_key: CHAT,
        target_agent: "next",
        source: &|key, seq| (key == CHAT && seq == 1).then_some(&source),
        decide: &|_, _| TransferDecision::Share("alice"),
    };
    let mut forged = row.clone();
    forged.metadata =
        Some(json!({"author_user_id": "mallory", "agent_id": "next", "visible": true}));
    assert_eq!(project_for_agent(&[forged], &access)[0].author, "alice");
    let unknown = [
        MessageRecord {
            id: "legacy".into(),
            ..row.clone()
        },
        MessageRecord {
            id: row_id("other", 1),
            ..row.clone()
        },
        MessageRecord {
            id: row_id(CHAT, 2),
            ..row.clone()
        },
        MessageRecord {
            role: "assistant".into(),
            ..row.clone()
        },
        MessageRecord {
            content: "stale".into(),
            ..row.clone()
        },
        MessageRecord {
            tool_name: Some("bash".into()),
            ..row.clone()
        },
        MessageRecord {
            tool_call_id: Some("tool".into()),
            ..row.clone()
        },
    ];
    assert!(project_for_agent(&unknown, &access).is_empty());
    let wrong_author = TransferAccess {
        decide: &|_, _| TransferDecision::Share("next"),
        ..access
    };
    assert!(project_for_agent(&[row], &wrong_author).is_empty());
}

#[test]
fn transfer_rechecks_authorization_and_private_research() {
    let _home = IsolatedAlephHome::new();
    let mut source = message(1, "assistant", "REVOKED_SENTINEL");
    if let SessionEvent::AssistantMessage { content, .. } = &mut source.event {
        content
            .blocks
            .push(json!({"type": "file", "id": "attachment"}));
    }
    let events = [
        source,
        message(2, "user", &"new. ".repeat(100)),
        message(3, "assistant", "latest"),
    ];
    let rows = events.iter().map(record).collect::<Vec<_>>();
    let permitted = std::cell::Cell::new(true);
    let access = TransferAccess {
        session_key: CHAT,
        target_agent: "next",
        source: &|_, seq| events.iter().find(|e| e.seq == seq),
        decide: &|_, event| match event.seq {
            1 if !permitted.get() => TransferDecision::Restricted("original"),
            2 => TransferDecision::Share("alice"),
            _ => TransferDecision::Share("original"),
        },
    };
    let shared = project_for_agent(&rows, &access);
    assert_eq!(shared[0].text, "REVOKED_SENTINEL");
    assert_eq!(shared[0].author, "original");
    permitted.set(false);
    let redacted = project_for_agent(&rows, &access);
    assert_eq!(redacted[0].text, "[内容受限]");
    assert_eq!(redacted[0].author, "original");
    assert!(!redacted
        .iter()
        .any(|row| row.text.contains("REVOKED_SENTINEL")));
    assert_eq!(rows[0].content, "REVOKED_SENTINEL");
    permitted.set(true);
    let db = crate::utils::paths::get_data_dir()
        .unwrap()
        .join("research.sqlite");
    let conn = rusqlite::Connection::open(db).unwrap();
    assert!(!crate::research::is_private_session(CHAT));
    conn.execute(
        "INSERT INTO research_studies(session,id,origin,body) VALUES (?1,'study','origin',?2)",
        [CHAT, r#"{"private":true}"#],
    )
    .unwrap();
    assert!(project_for_agent(&rows, &access).is_empty());
}

#[test]
fn handoff_admission_switch_has_the_same_visibility_as_send() {
    use crate::gateway::method_visibility::{treatment_of, Treatment};
    assert_eq!(
        treatment_of("chat.switch_agent"),
        Some(Treatment::KeyChecked)
    );
}

pub(crate) use handoff_admission::Fixture as HandoffFixture;

mod handoff_admission {
    use super::*;
    use crate::gateway::{
        agent_instance::{AgentInstanceConfig, AgentRegistry, AgentState},
        caller_identity::with_verified_caller_identity,
        event_bus::GatewayEventBus,
        execution_engine::{ExecutionError, SimpleExecutionEngine},
        handlers::{agent::AgentRunManager, chat},
        protocol::JsonRpcRequest,
        router::{AgentRouter, DesktopChat, SessionKey},
        session_manager::SessionState,
        session_store::{
            file_backend::{FileSessionStore, FileSessionStoreConfig},
            SessionStore,
        },
    };
    use aleph_protocol::chat_handoff::{SwitchAgent, SwitchBlock};
    use std::sync::Arc;
    use tokio::sync::Barrier;

    pub(crate) struct Fixture {
        runs: Arc<AgentRunManager>,
        pub(crate) sessions: Arc<dyn SessionStore>,
        pub(crate) agents: Arc<AgentRegistry>,
        approvals: Arc<crate::exec::ExecApprovalManager>,
        pub(crate) key: SessionKey,
        _root: tempfile::TempDir,
    }

    async fn as_user<F: std::future::Future>(user: &str, future: F) -> F::Output {
        with_verified_caller_identity(
            Some("member".into()),
            Some(user.into()),
            true,
            None,
            Some(user.into()),
            future,
        )
        .await
    }

    impl Fixture {
        pub(crate) async fn switched() -> (Self, AdmittedTurn) {
            as_user("alice", async {
                let f = Self::new().await;
                f.service().switch_agent(f.change()).await.unwrap();
                let turn = f.service().admit_turn(&f.key, Some(1)).await.unwrap();
                (f, turn)
            })
            .await
        }

        async fn new() -> Self {
            Self::with_backend(false).await
        }

        async fn with_backend(sqlite: bool) -> Self {
            use crate::gateway::session_manager::{SessionManager, SessionManagerConfig};
            let root = tempfile::tempdir().unwrap();
            let sessions: Arc<dyn SessionStore> = if sqlite {
                Arc::new(
                    SessionManager::new(SessionManagerConfig {
                        db_path: root.path().join("sessions.db"),
                        ..Default::default()
                    })
                    .unwrap(),
                )
            } else {
                Arc::new(
                    FileSessionStore::new(FileSessionStoreConfig {
                        base_dir: root.path().join("sessions"),
                        ..Default::default()
                    })
                    .unwrap(),
                )
            };
            let agents = Arc::new(AgentRegistry::new());
            for agent in ["main", "second", "private"] {
                agents
                    .register_config(
                        AgentInstanceConfig {
                            agent_id: agent.into(),
                            workspace: root.path().join(agent),
                            agent_dir: root.path().join("agents").join(agent),
                            allowed_users: (agent == "private").then(|| vec!["bob".into()]),
                            ..Default::default()
                        },
                        sessions.clone(),
                    )
                    .await;
            }
            let approvals = Arc::new(crate::exec::ExecApprovalManager::new());
            let runs = Arc::new(
                AgentRunManager::new(
                    Arc::new(AgentRouter::new()),
                    Arc::new(GatewayEventBus::new()),
                    agents.clone(),
                    Arc::new(SimpleExecutionEngine::new(Default::default())),
                )
                .with_approvals(Some(approvals.clone()))
                .with_session_store(sessions.clone()),
            );
            let key = sessions
                .create_desktop_chat(DesktopChat::new("main").unwrap())
                .await
                .unwrap();
            Self {
                runs,
                sessions,
                agents,
                approvals,
                key,
                _root: root,
            }
        }

        pub(crate) fn service(&self) -> &HandoffService {
            self.runs.handoff().unwrap()
        }

        fn change(&self) -> SwitchAgent {
            SwitchAgent {
                session_key: self.key.to_key_string(),
                agent_id: "second".into(),
                expected_revision: 0,
                request_id: "switch-1".into(),
            }
        }
    }

    mod model_prefix_tests {
        use super::*;
        use crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary;
        use crate::session::{
            events::{HandoffInput, RunEnvelopeSnapshot, RunHandoff, RunOutcome, TurnId},
            store::test_support::CountingStore,
            InProcessActorSessionService, SessionService,
        };

        fn seed(run: &str, id: TurnId, proof: &RunHandoff) -> SessionEvent {
            SessionEvent::SeedProvenance {
                execution: None,
                local_only: false,
                turn_id: id,
                source_run_id: Some(run.into()),
                handoff: Some(proof.clone()),
                telecom_provenance: Ordinary,
                loop_wakeup: None,
                at: 0,
            }
        }

        fn user(id: TurnId) -> SessionEvent {
            let mut event = message(0, "user", "repeat").event;
            if let SessionEvent::UserMessage {
                turn_id,
                author_user_id,
                ..
            } = &mut event
            {
                *turn_id = id;
                *author_user_id = None;
            }
            event
        }

        fn started(run: &str, proof: &RunHandoff, human_turn_id: Option<TurnId>) -> SessionEvent {
            SessionEvent::RunStarted {
                run_id: run.into(),
                envelope: Some(RunEnvelopeSnapshot {
                    human_turn_id,
                    handoff: Some(proof.clone()),
                    ..Default::default()
                }),
                project_root: None,
                workspace_evidence: None,
                telecom_provenance: Ordinary,
                at: 0,
            }
        }

        fn proof(id: TurnId, input: HandoffInput) -> RunHandoff {
            RunHandoff {
                agent_id: "second".into(),
                revision: 1,
                owner_user_id: "alice".into(),
                seed_turn_id: Some(id),
                input,
            }
        }

        fn finished(run: &str) -> SessionEvent {
            SessionEvent::RunFinished {
                run_id: run.into(),
                outcome: RunOutcome::Completed,
                at: 0,
            }
        }

        #[test]
        fn segment_pages_borrow_only_proven_rows_and_stop_at_each_revision() {
            let origin = proof(TurnId::new_v4(), HandoffInput::Human);
            let returned = RunHandoff {
                revision: 3,
                ..origin.clone()
            };
            let originals: Vec<_> = (1..=132)
                .map(|seq| message(seq, "user", "repeat"))
                .collect();
            let mut segments = history::Segments::default();
            for seq in (2..=130).step_by(2) {
                segments.push(seq, &origin).unwrap();
            }
            segments.push(132, &returned).unwrap();
            let pages: Vec<_> = segments.pages(&originals).map(|(_, page)| page).collect();
            assert_eq!(pages.iter().map(Vec::len).collect::<Vec<_>>(), [64, 1, 1]);
            for (row, original) in pages
                .into_iter()
                .flatten()
                .zip(originals.iter().skip(1).step_by(2))
            {
                assert!(std::ptr::eq(row, original));
            }
        }

        #[tokio::test]
        async fn model_prefix_rejects_a_return_to_a_closed_revision() {
            let _home = IsolatedAlephHome::new();
            let (f, turn) = Fixture::switched().await;
            let service =
                InProcessActorSessionService::new(CountingStore::in_memory().inner.clone());
            let [second, late, live] = std::array::from_fn(|_| TurnId::new_v4());
            let old = RunHandoff {
                revision: 0,
                agent_id: "main".into(),
                ..proof(late, HandoffInput::Human)
            };
            service
                .emit_batch(
                    &f.key,
                    vec![
                        seed("second", second, &proof(second, HandoffInput::Human)),
                        user(second),
                        seed("late", late, &old),
                        user(late),
                        seed("live", live, &proof(live, HandoffInput::Human)),
                        user(live),
                    ],
                    None,
                )
                .await
                .unwrap();
            let snapshot = service.raw_snapshot(&f.key).await.unwrap();
            let events = service.get_events(&f.key, None, None).await.unwrap();
            let result = AdmittedTurn::scope(
                Some(turn),
                "live".into(),
                model_prefix(&service, &f.key, &snapshot, &events),
            )
            .await;
            assert!(result.is_err());
        }

        #[tokio::test]
        async fn model_prefix_rechecks_and_clears_segments_on_both_backends() {
            use crate::session::SessionEventStore;
            let _home = IsolatedAlephHome::new();
            for sqlite in [false, true] {
                let (f, turn) = as_user("alice", async {
                    let f = Fixture::with_backend(sqlite).await;
                    for revision in 0..100 {
                        let change = SwitchAgent {
                            expected_revision: revision,
                            request_id: format!("switch-{revision}"),
                            agent_id: if revision % 2 == 0 { "second" } else { "main" }.into(),
                            ..f.change()
                        };
                        f.service().switch_agent(change).await.unwrap();
                    }
                    let turn = f.service().admit_turn(&f.key, Some(100)).await.unwrap();
                    (f, turn)
                })
                .await;
                let store = CountingStore::in_memory();
                let service = InProcessActorSessionService::new(store.inner.clone());
                let mut batch = Vec::new();
                let mut expected = Vec::new();
                for revision in 0..=100 {
                    if revision == 2 {
                        continue;
                    }
                    let id = TurnId::new_v4();
                    let agent = if revision % 2 == 0 { "main" } else { "second" };
                    let origin = RunHandoff {
                        revision,
                        agent_id: agent.into(),
                        ..proof(id, HandoffInput::Human)
                    };
                    let run = format!("run-{revision}");
                    batch.push(seed(&run, id, &origin));
                    expected.push(batch.len());
                    batch.push(user(id));
                    batch.push(started(&run, &origin, Some(id)));
                    let replies = match revision {
                        0 => 63,
                        1 => 64,
                        _ => 1,
                    };
                    for _ in 0..replies {
                        expected.push(batch.len());
                        batch.push(message(0, "assistant", agent).event);
                    }
                    batch.push(finished(&run));
                }
                let live = TurnId::new_v4();
                let current = RunHandoff {
                    revision: 100,
                    agent_id: "main".into(),
                    ..proof(live, HandoffInput::Human)
                };
                batch.extend([seed("live", live, &current), user(live)]);
                let seqs = service.emit_batch(&f.key, batch, None).await.unwrap();
                let snapshot = service.raw_snapshot(&f.key).await.unwrap();
                let events = service.get_events(&f.key, None, None).await.unwrap();
                let read = || {
                    AdmittedTurn::scope(
                        Some(turn.clone()),
                        "live".into(),
                        model_prefix(&service, &f.key, &snapshot, &events),
                    )
                };
                for restricted in [false, true] {
                    if restricted {
                        f.agents.remove("second").await.unwrap();
                    }
                    let prefix = read().await.unwrap().unwrap();
                    assert_eq!(prefix.first_live_seq, *seqs.last().unwrap());
                    assert_eq!(
                        prefix.rows.iter().map(|r| r.seq).collect::<Vec<_>>(),
                        expected.iter().map(|&i| seqs[i]).collect::<Vec<_>>()
                    );
                    for (row, &i) in prefix.rows.iter().zip(&expected) {
                        if let SessionEvent::AssistantMessage {
                            content: original, ..
                        } = &events[i].event
                        {
                            let text = if restricted && original.text == "second" {
                                "[内容受限]"
                            } else {
                                &original.text
                            };
                            assert!(
                                matches!(&row.event, SessionEvent::AssistantMessage {content, ..} if content.text == text)
                            );
                        }
                    }
                }
                store.inner.retire_from(&f.key, 1).await.unwrap();
                assert!(read().await.is_err());
                let next = TurnId::new_v4();
                let after_clear = RunHandoff {
                    seed_turn_id: Some(next),
                    ..current
                };
                service
                    .emit_batch(
                        &f.key,
                        vec![seed("next", next, &after_clear), user(next)],
                        None,
                    )
                    .await
                    .unwrap();
                let fresh = service.raw_snapshot(&f.key).await.unwrap();
                assert_ne!(fresh.revision.generation, snapshot.revision.generation);
                let events = service.get_events(&f.key, None, None).await.unwrap();
                let prefix = AdmittedTurn::scope(
                    Some(turn),
                    "next".into(),
                    model_prefix(&service, &f.key, &fresh, &events),
                )
                .await
                .unwrap()
                .unwrap();
                assert!(prefix.rows.is_empty());
            }
        }

        #[tokio::test]
        async fn model_prefix_keeps_recovered_questions_and_steering_without_tool_echoes() {
            let _home = IsolatedAlephHome::new();
            let (f, turn) = as_user("alice", async {
                let f = Fixture::new().await;
                f.service().switch_agent(f.change()).await.unwrap();
                let turn = f.service().admit_turn(&f.key, Some(1)).await.unwrap();
                (f, turn)
            })
            .await;
            let service =
                InProcessActorSessionService::new(CountingStore::in_memory().inner.clone());
            let [cmd, original, steer, other, unknown, now] =
                std::array::from_fn(|_| TurnId::new_v4());
            let fast = proof(cmd, HandoffInput::FastCommand);
            let human = proof(original, HandoffInput::Human);
            let inserted = proof(steer, HandoffInput::Steering);
            let reminder = "<system-reminder>Reconcile your scratchpad first.</system-reminder>";
            let mut interjection = user(steer);
            if let SessionEvent::UserMessage { content, .. } = &mut interjection {
                content.text = reminder.into();
            }
            let unverified: RunHandoff = serde_json::from_value(json!({
                "agent_id": "second", "revision": 1, "owner_user_id": "alice", "seed_turn_id": unknown
            }))
            .unwrap();
            let orphan = proof(other, HandoffInput::Human);
            let current = proof(now, HandoffInput::Human);
            let seq = service
                .emit_batch(
                    &f.key,
                    vec![
                        seed("fast", cmd, &fast),
                        user(cmd),
                        started("fast", &fast, Some(cmd)),
                        message(0, "assistant", "raw tool result").event,
                        finished("fast"),
                        started("orphan", &orphan, Some(other)),
                        message(0, "assistant", "missing seed").event,
                        finished("orphan"),
                        seed("crashed", original, &human),
                        user(original),
                        started("recovered", &human, None),
                        seed("recovered", steer, &inserted),
                        interjection,
                        SessionEvent::synthetic_user(steer, reminder.into()),
                        message(0, "assistant", "after steering").event,
                        finished("recovered"),
                        started("recovered", &human, None),
                        message(0, "assistant", "continued").event,
                        finished("recovered"),
                        seed("wrong", other, &orphan),
                        user(other),
                        started("different", &orphan, Some(other)),
                        message(0, "assistant", "wrong receipt").event,
                        finished("different"),
                        seed("unknown", unknown, &unverified),
                        user(unknown),
                        started("unknown", &unverified, Some(unknown)),
                        message(0, "assistant", "unverified reply").event,
                        finished("unknown"),
                        seed("live", now, &current),
                        user(now),
                        started("live", &current, Some(now)),
                    ],
                    None,
                )
                .await
                .unwrap();
            let snapshot = service.raw_snapshot(&f.key).await.unwrap();
            let events = service.get_events(&f.key, None, None).await.unwrap();
            let prefix = AdmittedTurn::scope(
                Some(turn),
                "live".into(),
                model_prefix(&service, &f.key, &snapshot, &events),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(prefix.first_live_seq, seq[30]);
            assert!(matches!(
                &prefix.rows[1].event,
                SessionEvent::UserMessage { content, .. } if content.text == reminder
            ));
            assert_eq!(
                prefix.rows.iter().map(|r| r.seq).collect::<Vec<_>>(),
                [seq[9], seq[12], seq[14], seq[17], seq[20]]
            );
        }

        #[tokio::test]
        async fn live_boundary_rescue_never_opens_the_fast_command_or_its_reply() {
            let _home = IsolatedAlephHome::new();
            let f = as_user("alice", Fixture::new()).await;
            let mut turn = as_user("alice", async {
                f.service().switch_agent(f.change()).await.unwrap();
                f.service().admit_turn(&f.key, Some(1)).await.unwrap()
            })
            .await;
            let [cmd, steer, last] = std::array::from_fn(|_| TurnId::new_v4());
            let unanswered = proof(last, HandoffInput::Steering);
            let fast = proof(cmd, HandoffInput::FastCommand);
            let inserted = proof(steer, HandoffInput::Steering);
            let mut log = vec![
                seed("fast", cmd, &fast),
                user(cmd),
                started("fast", &fast, Some(cmd)),
                message(0, "assistant", "raw result").event,
                finished("fast"),
                seed("fast", steer, &inserted),
                user(steer),
                seed("fast", last, &unanswered),
                user(last),
                started("rescue", &fast, None),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, event)| SessionEventRecord {
                seq: i as u64 + 1,
                event,
                created_at_ms: 0,
            })
            .collect::<Vec<_>>();
            turn.seed_turn_id = Some(cmd);
            assert!(live_boundary(&turn, "rescue", &log[..5], &log[..5]).is_err());
            assert_eq!(live_boundary(&turn, "rescue", &log, &log).unwrap(), 7);
            log[9].event = started("fast", &fast, Some(cmd));
            assert!(live_boundary(&turn, "rescue", &log, &log).is_err());
            turn.seed_turn_id = Some(last);
            log[9].event = started("rescue", &unanswered, None);
            assert_eq!(live_boundary(&turn, "rescue", &log, &log).unwrap(), 9);
            log[5].event = seed("foreign", steer, &inserted);
            assert!(live_boundary(&turn, "rescue", &log, &log).is_err());
            log[5].event = seed("fast", steer, &inserted);
            log[4].event = finished("different");
            assert!(live_boundary(&turn, "rescue", &log, &log).is_err());
        }

        #[tokio::test]
        async fn model_prefix_uses_durable_origins_outside_rpc_and_rechecks_access() {
            let _home = IsolatedAlephHome::new();
            let (f, turn) = as_user("alice", async {
                let f = Fixture::new().await;
                f.service().switch_agent(f.change()).await.unwrap();
                let turn = f.service().admit_turn(&f.key, Some(1)).await.unwrap();
                (f, turn)
            })
            .await;
            let service =
                InProcessActorSessionService::new(CountingStore::in_memory().inner.clone());
            let first = TurnId::new_v4();
            let now = TurnId::new_v4();
            let system = TurnId::new_v4();
            let old = RunHandoff {
                input: HandoffInput::Human,
                seed_turn_id: Some(first),
                agent_id: "main".into(),
                revision: 0,
                owner_user_id: "alice".into(),
            };
            let current = RunHandoff {
                input: HandoffInput::Human,
                seed_turn_id: Some(now),
                agent_id: "second".into(),
                revision: 1,
                owner_user_id: "alice".into(),
            };
            let background = RunHandoff {
                input: HandoffInput::Unverified,
                seed_turn_id: Some(system),
                ..old.clone()
            };
            let mut answer = message(0, "assistant", "public").event;
            if let SessionEvent::AssistantMessage { content, model, .. } = &mut answer {
                content.thinking = Some("private".into());
                content.thinking_signature = Some("signed".into());
                content
                    .blocks
                    .push(json!({"type":"tool_use", "input":"secret"}));
                *model = Some("old-model".into());
            }
            let seq = service
                .emit_batch(
                    &f.key,
                    vec![
                        message(0, "assistant", "unproven").event,
                        seed("r1", first, &old),
                        user(first),
                        started("r1", &old, Some(first)),
                        message(0, "system", "old summary").event,
                        answer,
                        SessionEvent::RunFinished {
                            run_id: "r1".into(),
                            outcome: RunOutcome::Completed,
                            at: 0,
                        },
                        message(0, "assistant", "outside run").event,
                        seed("background", system, &background),
                        user(system),
                        started("background", &background, None),
                        SessionEvent::RunFinished {
                            run_id: "background".into(),
                            outcome: RunOutcome::Completed,
                            at: 0,
                        },
                        seed("r2", now, &current),
                        user(now),
                        started("r2", &current, Some(now)),
                        message(0, "assistant", "live tool step").event,
                        user(TurnId::new_v4()),
                        SessionEvent::synthetic_user(now, "harness nudge".into()),
                    ],
                    None,
                )
                .await
                .unwrap();
            let snapshot = service.raw_snapshot(&f.key).await.unwrap();
            let events = service.get_events(&f.key, None, None).await.unwrap();
            let read = || model_prefix(&service, &f.key, &snapshot, &events);
            assert!(read().await.is_err());
            assert!(
                AdmittedTurn::scope(Some(turn.clone()), "wrong".into(), read())
                    .await
                    .is_err()
            );
            let mut recovered = turn.clone();
            recovered.seed_turn_id = Some(now);
            for (proof, run) in [(turn.clone(), "r2"), (recovered, "rescue")] {
                let prefix = AdmittedTurn::scope(Some(proof), run.into(), read())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(prefix.first_live_seq, seq[13]);
                assert_eq!(
                    prefix.rows.iter().map(|r| r.seq).collect::<Vec<_>>(),
                    [seq[2], seq[5]]
                );
                assert!(
                    matches!(&prefix.rows[0].event, SessionEvent::UserMessage { content, .. } if content.text == "repeat")
                );
                assert!(
                    matches!(&prefix.rows[1].event, SessionEvent::AssistantMessage { content, model: None, .. }
                    if content.text == "public" && content.thinking.is_none() && content.thinking_signature.is_none() && content.blocks.is_empty())
                );
            }
            let mut stale = turn.clone();
            stale.seed_turn_id = Some(first);
            assert!(AdmittedTurn::scope(Some(stale), "rescue".into(), read())
                .await
                .is_err());
            f.agents.remove("main").await.unwrap();
            let restricted = AdmittedTurn::scope(Some(turn.clone()), "r2".into(), read())
                .await
                .unwrap()
                .unwrap();
            assert!(
                matches!(&restricted.rows[1].event, SessionEvent::AssistantMessage { content, .. } if content.text == "[内容受限]")
            );
            service
                .emit_event(&f.key, user(TurnId::new_v4()))
                .await
                .unwrap();
            let stale = AdmittedTurn::scope(Some(turn.clone()), "r2".into(), read()).await;
            assert!(matches!(
                stale
                    .err()
                    .and_then(|error| error.downcast::<crate::session::SessionError>().ok()),
                Some(crate::session::SessionError::FoldChanged)
            ));
            let fresh = service.raw_snapshot(&f.key).await.unwrap();
            let events = service.get_events(&f.key, None, None).await.unwrap();
            let read = || model_prefix(&service, &f.key, &fresh, &events);
            f.agents.remove("second").await.unwrap();
            assert!(AdmittedTurn::scope(Some(turn), "r2".into(), read())
                .await
                .is_err());
        }

        #[tokio::test]
        async fn model_prefix_does_not_fall_back_after_switch_or_forge_an_owner() {
            as_user("alice", async {
                let f = Fixture::new().await;
                let service =
                    InProcessActorSessionService::new(CountingStore::in_memory().inner.clone());
                let snapshot = service.raw_snapshot(&f.key).await.unwrap();
                let read = || model_prefix(&service, &f.key, &snapshot, &[]);
                let original = f.service().admit_turn(&f.key, None).await.unwrap();
                assert!(
                    AdmittedTurn::scope(Some(original.clone()), "r".into(), read())
                        .await
                        .unwrap()
                        .is_none()
                );
                let mut wrong = original.clone();
                wrong.owner_user_id = "bob".into();
                assert!(AdmittedTurn::scope(Some(wrong), "r".into(), read())
                    .await
                    .is_err());
                f.service().switch_agent(f.change()).await.unwrap();
                assert!(AdmittedTurn::scope(Some(original), "r".into(), read())
                    .await
                    .is_err());
                let switched = f.service().admit_turn(&f.key, Some(1)).await.unwrap();
                assert!(AdmittedTurn::scope(Some(switched), "r".into(), read())
                    .await
                    .is_err());
            })
            .await;
        }
    }

    #[tokio::test]
    async fn replay_checks_owner_before_revision_and_keeps_the_registered_identity() {
        as_user("alice", async {
            let f = Fixture::new().await;
            let service = f.service();
            let change = f.change();
            let before = service.admit_turn(&f.key, None).await.unwrap();
            assert_eq!(before.execution_key, f.key);
            let switched = service.switch_agent(change.clone()).await.unwrap();
            assert_eq!(switched.revision, 1);
            let turn = service.admit_turn(&f.key, Some(1)).await.unwrap();
            assert_eq!(turn.execution_key.agent_id(), "second");
            assert_eq!(
                turn.execution_key.agent_id(),
                turn.binding.agent_id.as_str()
            );
            assert_eq!(turn.chat_key, f.key);
            assert!(f
                .sessions
                .get_metadata(&turn.execution_key)
                .await
                .unwrap()
                .is_none());
            for stale in [None, Some(0)] {
                assert_eq!(
                    service.admit_turn(&f.key, stale).await,
                    Err(HandoffError::Conflict)
                );
            }
            assert_eq!(
                as_user("bob", service.switch_agent(change.clone())).await,
                Err(HandoffError::Forbidden)
            );
            let next = SwitchAgent {
                agent_id: "main".into(),
                request_id: "back".into(),
                expected_revision: 1,
                ..change.clone()
            };
            assert_eq!(service.switch_agent(next).await.unwrap().revision, 2);
            f.agents.remove("second").await;
            assert_eq!(service.switch_agent(change).await.unwrap(), switched);
            assert_eq!(
                service
                    .admit_turn(&f.key, Some(2))
                    .await
                    .unwrap()
                    .execution_key,
                f.key
            );
        })
        .await;
    }

    #[tokio::test]
    async fn unverified_origins_projects_subagents_and_deleted_targets_cannot_switch() {
        as_user("alice", async {
            let f = Fixture::new().await;
            for key in [
                SessionKey::main("main"),
                SessionKey::project_room("main", "project"),
                SessionKey::subagent(f.key.clone(), "child"),
            ] {
                f.sessions.get_or_create(&key).await.unwrap();
                let change = SwitchAgent {
                    session_key: key.to_key_string(),
                    ..f.change()
                };
                assert!(f.service().switch_agent(change).await.is_err());
                assert!(f.sessions.chat_binding(&key).await.unwrap().is_none());
            }
            let denied = SwitchAgent {
                agent_id: "private".into(),
                ..f.change()
            };
            assert_eq!(
                f.service().switch_agent(denied).await,
                Err(HandoffError::Forbidden)
            );
            f.agents.remove("second").await;
            assert_eq!(
                f.service().switch_agent(f.change()).await,
                Err(HandoffError::Unavailable)
            );
            assert_eq!(
                f.sessions
                    .chat_binding(&f.key)
                    .await
                    .unwrap()
                    .unwrap()
                    .revision,
                0
            );
            f.sessions.close_session(&f.key, None).await.unwrap();
            assert_eq!(
                f.service().switch_agent(f.change()).await,
                Err(HandoffError::Blocked(SwitchBlock::ReadOnly))
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_queued_side_question_blocks_switching_its_desktop_chat() {
        as_user("alice", async {
            let f = Fixture::new().await;
            let side = crate::gateway::btw::side_key_for(&f.key).to_key_string();
            let ticket = crate::gateway::busy_queue::register(&side, 2, "queued-btw").unwrap();
            assert_eq!(
                f.service().switch_agent(f.change()).await,
                Err(HandoffError::Blocked(SwitchBlock::Queue))
            );
            drop(ticket);
            assert_eq!(
                f.service().switch_agent(f.change()).await.unwrap().revision,
                1
            );
        })
        .await;
    }

    #[tokio::test]
    async fn queue_and_live_approval_block_without_consuming_either() {
        as_user("alice", async {
            let f = Fixture::new().await;
            let session = f.key.to_key_string();
            let ticket = crate::gateway::busy_queue::register(&session, 2, "queued").unwrap();
            assert_eq!(
                f.service().switch_agent(f.change()).await,
                Err(HandoffError::Blocked(SwitchBlock::Queue))
            );
            assert_eq!(
                crate::gateway::busy_queue::pending_for(&session)[0].run_id,
                "queued"
            );
            drop(ticket);
            let approval = crate::exec::decision::ExecApprovalRequest {
                id: uuid::Uuid::new_v4().to_string(),
                command: "test".into(),
                cwd: None,
                analysis: crate::exec::analysis::CommandAnalysis::not_a_command(),
                agent_id: "main".into(),
                session_key: session,
                reason: None,
                originator_user_id: None,
                grant_key: None,
                allowed_decisions: crate::exec::allowed_decisions::session_max(),
            };
            let (id, _rx, _) = f
                .approvals
                .register_pending(f.approvals.create(&approval, 120_000));
            assert_eq!(
                f.service().switch_agent(f.change()).await,
                Err(HandoffError::Blocked(SwitchBlock::Approval))
            );
            assert!(f.approvals.get_pending(&id).is_some());
            assert_eq!(
                f.sessions
                    .chat_binding(&f.key)
                    .await
                    .unwrap()
                    .unwrap()
                    .revision,
                0
            );
        })
        .await;
    }

    #[tokio::test]
    async fn switched_execution_queue_blocks_snapshot_and_new_switch_on_the_stable_chat() {
        as_user("alice", async {
            let f = Fixture::new().await;
            let service = f.service();
            service.switch_agent(f.change()).await.unwrap();
            let turn = service.admit_turn(&f.key, Some(1)).await.unwrap();
            let session = turn.execution_key.to_key_string();
            assert_ne!(session, f.key.to_key_string());
            let ticket = crate::gateway::busy_queue::register(&session, 2, "executing").unwrap();
            let change = SwitchAgent {
                agent_id: "main".into(),
                expected_revision: 1,
                request_id: "switch-back".into(),
                ..f.change()
            };
            let snapshot = service.snapshot(&f.key).await.unwrap();
            assert_eq!(snapshot.blocked, Some(SwitchBlock::Queue));
            assert_eq!(
                service.switch_agent(change.clone()).await,
                Err(HandoffError::Blocked(SwitchBlock::Queue))
            );
            assert_eq!(
                f.sessions.chat_binding(&f.key).await.unwrap(),
                Some(turn.binding)
            );
            assert_eq!(
                crate::gateway::busy_queue::pending_for(&session)[0].run_id,
                "executing"
            );
            drop(ticket);
            assert_eq!(service.switch_agent(change).await.unwrap().revision, 2);
        })
        .await;
    }

    #[tokio::test]
    async fn handoff_switch_and_clear_cancel_summary_waiting_on_provider() {
        use crate::memory::{
            session_compactor::SessionCompactor,
            store::{
                markdown::MarkdownSessionStore,
                raw_memory::{RawMemorySource, RawMemoryStore},
            },
        };
        use crate::providers::{
            adapter::{ProviderResponse, RequestPayload},
            AiProvider,
        };
        use tokio::sync::Notify;
        #[derive(Default)]
        struct Paused {
            entered: Notify,
            resume: Notify,
        }
        impl AiProvider for Paused {
            fn process<'a>(
                &'a self,
                _: RequestPayload<'a>,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = crate::error::Result<ProviderResponse>>
                        + Send
                        + 'a,
                >,
            > {
                Box::pin(async move {
                    self.entered.notify_one();
                    self.resume.notified().await;
                    Ok(ProviderResponse::text_only("short".into()))
                })
            }
            fn name(&self) -> &str {
                "paused"
            }
            fn color(&self) -> &str {
                "#000"
            }
        }
        let _home = IsolatedAlephHome::new();
        crate::session::in_process::install_test_session_service();
        as_user("alice", async {
            for clear in [false, true] {
                let f = Fixture::new().await;
                let agent = f.agents.get("main").await.unwrap();
                for seq in 1..=8 {
                    let role = if seq % 2 == 1 { "user" } else { "assistant" };
                    f.sessions
                        .append_message(&f.key, record(&message(seq, role, "private history")))
                        .await
                        .unwrap();
                }
                let store = Arc::new(
                    MarkdownSessionStore::new(&f._root.path().join("memory"))
                        .await
                        .unwrap(),
                );
                let paused = Arc::new(Paused::default());
                let compactor = SessionCompactor::new(
                    store.clone(),
                    SessionCompactorConfig {
                        fresh_tail_count: 2,
                        ..Default::default()
                    },
                )
                .with_provider(paused.clone())
                .with_transcript_indexing();
                let write = compactor.post_turn_compress_partition(&agent, &f.key, "main".into());
                let change = async {
                    paused.entered.notified().await;
                    if clear {
                        let result = chat::handle_clear(
                            JsonRpcRequest::with_id(
                                "chat.clear",
                                Some(json!({"session_key": f.key.to_key_string()})),
                                json!(1),
                            ),
                            f.sessions.clone(),
                            Some(f.runs.clone()),
                        )
                        .await;
                        assert!(result.error.is_none(), "{:?}", result.error);
                    } else {
                        f.service().switch_agent(f.change()).await.unwrap();
                    }
                    paused.resume.notify_one();
                };
                let (result, ()) =
                    tokio::time::timeout(std::time::Duration::from_secs(10), async {
                        tokio::join!(write, change)
                    })
                    .await
                    .unwrap();
                assert_eq!(result.unwrap().d0_created, 0);
                for source in [
                    RawMemorySource::PreCompress,
                    RawMemorySource::SessionCompressed,
                    RawMemorySource::Transcript,
                ] {
                    assert!(store
                        .get_raw_by_source(source, "main", 1)
                        .await
                        .unwrap()
                        .is_empty());
                }
            }
        })
        .await;
    }

    #[tokio::test]
    async fn handoff_detached_compression_rechecks_the_chat_after_switching_back() {
        use crate::memory::{
            session_compactor::SessionCompactor, store::markdown::MarkdownSessionStore,
        };

        let _home = IsolatedAlephHome::new();
        as_user("alice", async {
            let f = Fixture::new().await;
            let agent = f.agents.get("main").await.unwrap();
            for seq in 1..=8 {
                let role = if seq % 2 == 1 { "user" } else { "assistant" };
                f.sessions
                    .append_message(&f.key, record(&message(seq, role, "private history")))
                    .await
                    .unwrap();
            }
            for revision in [0, 2] {
                if revision > 0 {
                    f.service().switch_agent(f.change()).await.unwrap();
                    f.service()
                        .switch_agent(SwitchAgent {
                            agent_id: "main".into(),
                            expected_revision: 1,
                            request_id: "return".into(),
                            ..f.change()
                        })
                        .await
                        .unwrap();
                }
                let root = f._root.path().join(format!("memory-{revision}"));
                let store = MarkdownSessionStore::new(&root).await.unwrap();
                let compactor = SessionCompactor::new(
                    Arc::new(store),
                    SessionCompactorConfig {
                        fresh_tail_count: 2,
                        ..Default::default()
                    },
                );
                let result = compactor
                    .post_turn_compress_partition(&agent, &f.key, "main".into())
                    .await
                    .unwrap();
                assert_eq!(result.d0_created > 0, revision == 0);
            }
        })
        .await;
    }

    #[tokio::test]
    async fn handoff_search_excludes_old_event_index_and_keeps_current_tool_results() {
        use crate::builtin_tools::{
            ctx_search::SearchSource, CtxSearchArgs, CtxSearchTool, RecallEventsArgs,
            RecallEventsTool,
        };
        use crate::context::fabric::tool_admission::with_tool_admission;
        use crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary;
        use crate::session::{
            events::{HandoffInput, RunHandoff, ToolOutput, ToolOutputMetadata, ToolResultSource},
            in_process::install_test_session_service,
            SessionService,
        };
        use crate::tools::{
            result_store::{install_test_tool_result_store, ToolResultStore},
            AlephTool,
        };

        let _home = IsolatedAlephHome::new();
        as_user("alice", async {
            let f = Fixture::new().await;
            let service = install_test_session_service();
            let blobs = ToolResultStore::for_session(
                &install_test_tool_result_store(),
                f.key.to_key_string(),
            );
            let tool_pair = |call: &str, body: &str| {
                let turn_id = uuid::Uuid::new_v4();
                let primary = blobs.archive_raw(call, "file_read", body).unwrap();
                [
                    SessionEvent::ToolCallRequested {
                        turn_id,
                        call_id: call.into(),
                        name: "file_read".into(),
                        input: json!({}),
                        identity: None,
                        at: 1,
                    },
                    SessionEvent::ToolResult {
                        turn_id,
                        call_id: call.into(),
                        output: ToolOutput {
                            value: json!(body),
                            metadata: ToolOutputMetadata {
                                source: Some(ToolResultSource::Archived(primary)),
                                ..Default::default()
                            },
                        },
                        at: 2,
                    },
                ]
            };
            f.service().switch_agent(f.change()).await.unwrap();
            for event in tool_pair("old", "unsharedneedle") {
                service.emit_event(&f.key, event).await.unwrap();
            }
            f.service()
                .switch_agent(SwitchAgent {
                    agent_id: "main".into(),
                    request_id: "back".into(),
                    expected_revision: 1,
                    ..f.change()
                })
                .await
                .unwrap();
            let turn = f.service().admit_turn(&f.key, Some(2)).await.unwrap();
            let turn_id = uuid::Uuid::nil();
            let seed = SessionEvent::SeedProvenance {
                execution: None,
                local_only: false,
                turn_id,
                source_run_id: Some("run".into()),
                handoff: Some(RunHandoff {
                    agent_id: "main".into(),
                    revision: 2,
                    owner_user_id: "alice".into(),
                    seed_turn_id: Some(turn_id),
                    input: HandoffInput::Human,
                }),
                telecom_provenance: Ordinary,
                loop_wakeup: None,
                at: 0,
            };
            for event in [seed, message(0, "user", "now").event]
                .into_iter()
                .chain(tool_pair("new", "currentneedle"))
            {
                service.emit_event(&f.key, event).await.unwrap();
            }
            AdmittedTurn::scope(
                Some(turn),
                "run".into(),
                crate::sandbox::context::SESSION_ID.scope(
                    f.key.clone(),
                    with_tool_admission(None, f.key.to_key_string(), Default::default(), async {
                        for (query, expected) in [("unsharedneedle", 0), ("currentneedle", 1)] {
                            let output = RecallEventsTool::new()
                                .call(RecallEventsArgs {
                                    query: query.into(),
                                    limit: None,
                                })
                                .await
                                .unwrap();
                            assert_eq!(output.matched, expected);
                        }
                        let carried =
                            crate::context::fabric::tool_admission::carry_tool_admission(async {
                                RecallEventsTool::new()
                                    .call(RecallEventsArgs {
                                        query: "currentneedle".into(),
                                        limit: None,
                                    })
                                    .await
                                    .unwrap()
                            });
                        assert_eq!(tokio::spawn(carried).await.unwrap().matched, 1);
                        let results = CtxSearchTool::new()
                            .call(CtxSearchArgs {
                                source: Some(SearchSource::Outputs),
                                queries: Some(vec![
                                    "unsharedneedle".into(),
                                    "currentneedle".into(),
                                ]),
                                query: None,
                                limit: None,
                            })
                            .await
                            .unwrap()
                            .results;
                        assert!(results[0].hits.is_empty());
                        assert_eq!(results[1].hits.len(), 1);
                    }),
                ),
            )
            .await;
        })
        .await;
    }

    #[tokio::test]
    async fn handoff_history_tools_do_not_reopen_the_original_log_after_a_switch() {
        use crate::builtin_tools::{
            decompress::{RestoreSource, SessionDecompressArgs, SessionDecompressTool},
            sessions::{
                context_view::{ContextStatusArgs, ContextStatusTool},
                SessionCompactArgs, SessionCompactTool,
            },
        };
        use crate::context::fabric::{tool_admission::*, ContextFabric};
        use crate::session::{
            in_process::InProcessActorSessionService,
            store::{migrate_add_session_events, SqliteEventStore},
            SessionService,
        };
        use crate::tools::AlephTool;

        as_user("alice", async {
            let f = Fixture::new().await;
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            migrate_add_session_events(&conn).unwrap();
            let store = Arc::new(SqliteEventStore::new(conn));
            let service = InProcessActorSessionService::new(store.clone());
            service
                .emit_event(&f.key, message(1, "user", "ORIGINAL_ONLY").event)
                .await
                .unwrap();
            let fabric = Arc::new(
                ContextFabric::builder(Arc::new(tokio::sync::RwLock::new(
                    crate::extension::registry::PluginRegistry::new(),
                )))
                .policy_store(store)
                .build(),
            );
            for revision in 0..=2 {
                if revision > 0 {
                    f.service()
                        .switch_agent(SwitchAgent {
                            agent_id: if revision == 1 { "second" } else { "main" }.into(),
                            request_id: format!("change-{revision}"),
                            expected_revision: revision - 1,
                            ..f.change()
                        })
                        .await
                        .unwrap();
                }
                let turn = f
                    .service()
                    .admit_turn(&f.key, Some(revision))
                    .await
                    .unwrap();
                AdmittedTurn::scope(
                    Some(turn),
                    "run".into(),
                    with_tool_admission(
                        Some(fabric.clone()),
                        f.key.to_key_string(),
                        Default::default(),
                        async move {
                            tokio::spawn(carry_tool_admission(async move {
                                let page = SessionDecompressTool::new()
                                    .call(SessionDecompressArgs {
                                        source: Some(RestoreSource::History),
                                        from_seq: Some(1),
                                        to_seq: Some(1),
                                        ..Default::default()
                                    })
                                    .await;
                                let status = ContextStatusTool
                                    .call(ContextStatusArgs { fold_id: None })
                                    .await;
                                if revision == 0 {
                                    assert!(page.unwrap().rendered.contains("ORIGINAL_ONLY"));
                                    status.unwrap();
                                } else {
                                    // No active run evidence exists for this raw range.
                                    assert!(page.is_err());
                                    assert!(status.is_err());
                                    let error = SessionCompactTool::new()
                                        .call(SessionCompactArgs::default())
                                        .await
                                        .unwrap_err();
                                    assert!(error.to_string().contains("handoff"));
                                }
                            }))
                            .await
                            .unwrap();
                        },
                    ),
                )
                .await;
            }
        })
        .await;
    }

    #[tokio::test]
    async fn registration_rechecks_access_and_the_exact_instance_after_restore() {
        let (f, turn) = Fixture::switched().await;
        let proof = turn.run_handoff();
        let (restored, original) = restore_turn(&f.sessions, &f.agents, &f.key, Some(&proof))
            .await
            .unwrap();
        AdmittedTurn::scope(restored, "wake".into(), async {
            assert!(
                f.agents
                    .set_allowed_users("second", Some(vec!["bob".into()]))
                    .await
            );
            let denied = f.agents.get("second").await.unwrap();
            for agent in [&original, &denied] {
                assert!(matches!(
                    check_registered_turn(&f.key, "wake", agent).await,
                    Err(ExecutionError::Cancelled)
                ));
            }

            assert!(f.agents.set_allowed_users("second", None).await);
            assert!(matches!(
                check_registered_turn(&f.key, "wake", &original).await,
                Err(ExecutionError::Cancelled)
            ));
            let current = f.agents.get("second").await.unwrap();
            check_registered_turn(&f.key, "wake", &current)
                .await
                .unwrap();
            current.set_state(AgentState::Stopping).await;
            assert!(matches!(
                check_registered_turn(&f.key, "wake", &current).await,
                Err(ExecutionError::Cancelled)
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn registration_rejects_an_owner_deactivated_after_restore() {
        use crate::gateway::security::store::{
            install_users_store, SecurityStore, UserRole, UserStatus,
        };
        if !crate::utils::test_process::in_fresh_test_process().await {
            return;
        }
        let users = Arc::new(SecurityStore::in_memory().unwrap());
        users
            .create_user("alice", "Alice", UserRole::Member)
            .unwrap();
        install_users_store(users.clone());
        let (f, turn) = Fixture::switched().await;
        let (restored, agent) =
            restore_turn(&f.sessions, &f.agents, &f.key, Some(&turn.run_handoff()))
                .await
                .unwrap();
        AdmittedTurn::scope(restored, "wake".into(), async {
            check_registered_turn(&f.key, "wake", &agent).await.unwrap();
            users
                .update_user("alice", None, None, Some(UserStatus::Deactivated))
                .unwrap();
            assert!(matches!(
                check_registered_turn(&f.key, "wake", &agent).await,
                Err(ExecutionError::Cancelled)
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn registration_does_not_instantiate_a_lazy_replacement() {
        let (f, turn) = Fixture::switched().await;
        let original = f.agents.get("second").await.unwrap();
        let mut replacement = original.config().clone();
        replacement.workspace = f._root.path().join("replacement");
        let workspace = replacement.workspace.clone();
        f.agents
            .register_config(replacement, f.sessions.clone())
            .await;
        let result = AdmittedTurn::scope(
            Some(turn),
            "wake".into(),
            check_registered_turn(&f.key, "wake", &original),
        )
        .await;
        assert!(matches!(result, Err(ExecutionError::Cancelled)));
        assert!(!workspace.exists());
    }

    #[tokio::test]
    async fn registration_rechecks_revision_zero_turns_and_preserves_unscoped_wakes() {
        let f = as_user("alice", Fixture::new()).await;
        let (turn, agent) = restore_turn(&f.sessions, &f.agents, &f.key, None)
            .await
            .unwrap();
        check_registered_turn(&f.key, "legacy", &agent)
            .await
            .unwrap();
        let turn = turn.unwrap();
        let mut wrong_owner = turn.clone();
        wrong_owner.owner_user_id = "bob".into();
        let check = || check_registered_turn(&f.key, "wake", &agent);
        assert!(matches!(
            AdmittedTurn::scope(Some(wrong_owner), "wake".into(), check()).await,
            Err(ExecutionError::Cancelled)
        ));
        AdmittedTurn::scope(Some(turn), "wake".into(), async {
            check().await.unwrap();
            assert!(matches!(
                check_registered_turn(&f.key, "other", &agent).await,
                Err(ExecutionError::Cancelled)
            ));
            f.sessions
                .set_state(&f.key, SessionState::Stopped)
                .await
                .unwrap();
            assert!(matches!(check().await, Err(ExecutionError::Cancelled)));
        })
        .await;
    }

    #[tokio::test]
    async fn only_the_registered_worker_can_use_the_current_target_and_attest_its_reply() {
        as_user("alice", async {
            let f = Fixture::new().await;
            let service = f.service();
            service.switch_agent(f.change()).await.unwrap();
            let params = serde_json::from_value(
                json!({"message":"hi", "session_key":f.key.to_key_string(), "expected_revision":1}),
            )
            .unwrap();
            let admission = f.runs.admit_chat(&params, &f.key).await.unwrap().unwrap();
            let agent = admission.agent();
            let original = f.agents.get("main").await.unwrap();
            assert!(check_registered_turn(&f.key, "run", &agent).await.is_err());
            admission
                .register("run".into(), async {
                    check_registered_turn(&f.key, "run", &agent).await.unwrap();
                    assert!(check_registered_turn(&f.key, "other", &agent)
                        .await
                        .is_err());
                    assert!(check_registered_turn(&f.key, "run", &original)
                        .await
                        .is_err());
                    assert_eq!(AdmittedTurn::author("run").as_deref(), Some("second"));
                    assert_eq!(AdmittedTurn::author("other"), None);
                })
                .await;
            assert_eq!(AdmittedTurn::author("run"), None);
        })
        .await;
    }

    #[tokio::test]
    async fn new_epoch_closes_the_original_and_has_no_inherited_switch_authority() {
        as_user("alice", async {
            let f = Fixture::new().await;
            let next = crate::gateway::handlers::session::handle_new_session_db(
                JsonRpcRequest::with_id(
                    "sessions.new",
                    Some(json!({"session_key":f.key.to_key_string()})),
                    json!(1),
                ),
                f.sessions.clone(),
            )
            .await
            .result
            .unwrap();
            let key =
                SessionKey::from_key_string(next["new_session_key"].as_str().unwrap()).unwrap();
            assert_eq!(key, f.key.with_next_epoch());
            assert!(!chat::requires_chat_admission(&key));
            assert!(f.service().snapshot(&key).await.is_none());
            assert_eq!(
                f.service().switch_agent(f.change()).await,
                Err(HandoffError::Blocked(SwitchBlock::ReadOnly))
            );
        })
        .await;
    }

    #[tokio::test]
    async fn concurrent_switch_and_send_have_one_winner() {
        as_user("alice", async {
            let f = Fixture::new().await;
            let start = Barrier::new(2);
            let send = async {
                let params = serde_json::from_value(json!({"session_key":f.key.to_key_string(),"message":"hello","expected_revision":0})).unwrap();
                start.wait().await;
                let admission = f.runs.admit_chat(&params, &f.key).await?;
                let ticket = crate::gateway::busy_queue::register(&f.key.to_key_string(), 2, "sent").unwrap();
                drop(admission);
                Ok::<_,HandoffError>(ticket)
            };
            let switch = async { start.wait().await; f.service().switch_agent(f.change()).await };
            let (sent, switched) = tokio::join!(send, switch);
            assert!(matches!((sent, switched), (Ok(_),Err(HandoffError::Blocked(SwitchBlock::Queue))) | (Err(HandoffError::Conflict), Ok(_))));
        }).await;
    }

    #[tokio::test]
    async fn session_create_before_thinking_uses_the_same_personal_origin_and_target_checks() {
        use crate::gateway::handlers::session::handle_create_db;
        as_user("alice", async {
            let f = Fixture::new().await;
            let create = |params| {
                handle_create_db(
                    JsonRpcRequest::with_id("session.create", Some(params), json!(1)),
                    f.sessions.clone(),
                    Some(f.runs.clone()),
                )
            };
            for (params, expected) in [
                (json!({"independent_chat":true}), "main"),
                (json!({"independent_chat":true, "name":"second"}), "second"),
            ] {
                let created = create(params).await.result.unwrap();
                let key =
                    SessionKey::from_key_string(created["session_key"].as_str().unwrap()).unwrap();
                assert_eq!(created["name"], expected);
                assert_eq!(
                    created["agent_binding"],
                    json!({"agent_id":expected, "revision":0})
                );
                let turn = f.service().admit_turn(&key, Some(0)).await.unwrap();
                assert_eq!(turn.execution_key.agent_id(), expected);
                let mut switch = f.change();
                switch.session_key = key.to_key_string();
                switch.agent_id = if expected == "main" { "second" } else { "main" }.into();
                assert_eq!(f.service().switch_agent(switch).await.unwrap().revision, 1);
            }
            for (name, reason) in [("private", "forbidden"), ("missing", "unavailable")] {
                let denied = create(json!({"independent_chat":true, "name":name})).await;
                assert_eq!(denied.error.unwrap().data.unwrap()["reason"], reason);
            }
            let legacy = create(json!({"name":"main"})).await.result.unwrap();
            assert!(legacy.get("agent_binding").is_none());
            assert!(legacy["session_key"]
                .as_str()
                .unwrap()
                .starts_with("agent:main:session_"));
            let unverified = with_verified_caller_identity(
                Some("member".into()),
                Some("alice".into()),
                false,
                None,
                None,
                create(json!({"independent_chat":true})),
            )
            .await;
            assert_eq!(
                unverified.error.unwrap().data.unwrap()["reason"],
                "forbidden"
            );
            f.agents.remove("main").await;
            let unavailable = create(json!({"independent_chat":true})).await;
            assert_eq!(
                unavailable.error.unwrap().data.unwrap()["reason"],
                "unavailable"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn fallback_rejected_first_send_leaves_history_unchanged() {
        as_user("alice", async {
            let f = Fixture::new().await;
            let send = |params| {
                chat::handle_send(
                    JsonRpcRequest::with_id("chat.send", Some(params), json!(1)),
                    f.runs.clone(),
                )
            };
            let path = f._root.path().canonicalize().unwrap();
            for params in [
                json!({"message":"hi", "independent_chat":true,
                    "model_override":{"kind":"qualified","provider":"missing","model":"removed"}}),
                json!({"message":"hi", "independent_chat":true, "initial_directory":path,
                    "thinking":"invalid-level"}),
            ] {
                assert!(send(params).await.error.is_some());
                let rows = f.sessions.list_sessions(Default::default()).await.unwrap();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].key, f.key.to_key_string());
            }
            let sent =
                send(json!({"message":"hi", "independent_chat":true, "initial_directory":path}))
                    .await
                    .result
                    .unwrap();
            let key = SessionKey::from_key_string(sent["session_key"].as_str().unwrap()).unwrap();
            let row = f.sessions.get_metadata(&key).await.unwrap().unwrap();
            let directory = crate::gateway::handlers::session::read_directory(&row).unwrap();
            assert_eq!(directory.revision, 1);
            assert_eq!(directory.selection.unwrap().cwd, path);
            assert_eq!(
                f.sessions
                    .chat_binding(&key)
                    .await
                    .unwrap()
                    .unwrap()
                    .revision,
                0
            );
        })
        .await;
    }

    #[tokio::test]
    async fn fallback_refuses_channel_spoof_and_returns_binding_on_success() {
        as_user("alice", async {
            let f = Fixture::new().await;
            let send = |params| chat::handle_send(JsonRpcRequest::with_id("chat.send", Some(params), json!(1)), f.runs.clone());
            let spoof = send(json!({"message":"test", "channel":"telegram", "agent_id":"main", "independent_chat":true})).await;
            assert_eq!(spoof.error.unwrap().data.unwrap()["reason"], "forbidden");
            let sent = send(json!({"message":"test", "channel":"gui:chat", "agent_id":"main", "independent_chat":true})).await.result.unwrap();
            assert_eq!(sent["agent_binding"], json!({"agent_id":"main","revision":0}));
            let key = SessionKey::from_key_string(sent["session_key"].as_str().unwrap()).unwrap();
            assert_ne!(key, f.key);
            assert_eq!(f.sessions.chat_binding(&key).await.unwrap().unwrap().revision, 0);
        }).await;
    }
}
