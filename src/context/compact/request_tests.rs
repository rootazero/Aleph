use super::*;
use crate::{
    context::{
        budget::ContextBudgetConfig,
        compact::{
            compactor::tests::CapturingProvider,
            manual::{
                compact_ranges,
                tests::{
                    assistant, ready_compactor, seeded_session, tail_budget_opts, test_fabric, user,
                },
            },
        },
    },
    gateway::{
        handoff::{AdmittedTurn, HandoffFixture, ModelPrefix},
        telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
    },
    providers::message::ContentBlock,
    session::{
        events::{HandoffInput, RunEnvelopeSnapshot, RunHandoff},
        service::RawStoreAccess,
        InProcessActorSessionService, SessionHandle,
    },
    thinker::nudges::INTERRUPTION_NOTE,
    utils::paths::IsolatedAlephHome,
};
use std::sync::Arc;
use tokio::sync::Mutex;

fn transcript(messages: &[UnifiedMessage]) -> String {
    messages
        .iter()
        .map(UnifiedMessage::transcript_text)
        .collect::<Vec<_>>()
        .join("\n")
}

async fn append_call(service: &dyn SessionService, id: &SessionId, name: &str, error: &str) {
    let mut call = assistant(0, "").event;
    let SessionEvent::AssistantMessage {
        turn_id, content, ..
    } = &mut call
    else {
        unreachable!()
    };
    let turn_id = *turn_id;
    content
        .blocks
        .push(serde_json::json!({"type":"tool_use", "id":"same-call", "name":name, "input":{}}));
    for event in [
        call,
        SessionEvent::ToolCallRequested {
            turn_id,
            call_id: "same-call".into(),
            name: name.into(),
            input: serde_json::json!({}),
            identity: None,
            at: 0,
        },
        SessionEvent::ToolError {
            turn_id,
            call_id: "same-call".into(),
            error: error.into(),
            delivery_unavailable: false,
            at: 0,
        },
    ] {
        service.emit_event(id, event).await.unwrap();
    }
}

fn assert_live_exchange(messages: &[UnifiedMessage]) {
    let text = transcript(messages);
    for secret in [
        "old-summary",
        "old-system",
        "old-tool",
        "old-error",
        "private-answer",
        "migration",
        INTERRUPTION_NOTE,
    ] {
        assert!(!text.contains(secret), "{secret} leaked into {text}");
    }
    assert_eq!(text.matches("live-error").count(), 1, "{text}");
    let results = messages.iter().filter(|m| m.is_tool_result()).count();
    assert_eq!(results, 1);
    assert!(messages.windows(2).any(|pair| matches!(pair,
        [UnifiedMessage::Assistant { content }, UnifiedMessage::ToolResult { tool_call_id, tool_name, .. }]
            if tool_name == "live-tool" && content.iter().any(|block| matches!(block,
                ContentBlock::ToolCall { id, .. } if id == tool_call_id))
    )), "{text}");
}

#[tokio::test]
async fn handoff_history_isolated_through_render_and_retry() {
    let (service, store, id) = seeded_session(12).await;
    let fabric = test_fabric(&store);
    let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string()).unwrap();
    let fold = compact_ranges(
        &caller,
        &service,
        Some(&ready_compactor("old-summary".into())),
        Some(&fabric),
        &id,
        &tail_budget_opts(),
        Some(&[(3, 5)]),
        None,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(fold.compacted);
    service
        .emit_event(
            &id,
            SessionEvent::SystemMessage {
                turn_id: uuid::Uuid::new_v4(),
                content: "old-system".into(),
                at: 0,
            },
        )
        .await
        .unwrap();
    append_call(&service, &id, "old-tool", "old-error").await;
    service
        .emit_event(
            &id,
            SessionEvent::RunFinished {
                run_id: "old-run".into(),
                outcome: RunOutcome::Cancelled,
                at: 0,
            },
        )
        .await
        .unwrap();
    let repeated = "same-input 🙂中文";
    let same = service
        .emit_event(&id, user(0, repeated).event)
        .await
        .unwrap();
    let long = service
        .emit_event(&id, assistant(0, &"allowed-detail ".repeat(800)).event)
        .await
        .unwrap();
    let private = service
        .emit_event(&id, assistant(0, "private-answer").event)
        .await
        .unwrap();
    let first_live_seq = service
        .emit_event(&id, user(0, repeated).event)
        .await
        .unwrap();
    append_call(&service, &id, "live-tool", "live-error").await;
    let log = service.get_events(&id, None, None).await.unwrap();
    let unswitched = RequestHistory::load_for_request(&service, Some(&fabric), &id, false)
        .await
        .unwrap();
    let original = transcript(&unswitched.render().0);
    for text in [
        "old-summary",
        "old-system",
        "old-error",
        "private-answer",
        INTERRUPTION_NOTE,
    ] {
        assert!(original.contains(text), "missing {text}");
    }
    let budget = small_budget();
    for originals_only in [false, true] {
        for transfer in [true, false] {
            let mut rows = Vec::new();
            if transfer {
                rows.extend(
                    log.iter()
                        .filter(|r| r.seq == same || r.seq == long)
                        .cloned(),
                );
                rows.push(assistant(private, "[内容受限]"));
            }
            let snapshot = RequestSnapshot {
                raw: authorized_snapshot(&service, &caller, &id).await.unwrap(),
                events: log.clone(),
                prefix: Some(ModelPrefix {
                    first_live_seq,
                    rows,
                }),
            };
            let history = RequestHistory::load_snapshot(
                &service,
                Some(&fabric),
                &id,
                originals_only,
                caller.clone(),
                service.raw_store(RawStoreAccess(())).unwrap(),
                snapshot,
            )
            .await
            .unwrap();
            assert!(!history.can_fold());
            assert_eq!(history.events.len(), log.len());
            let (mut messages, transient) = history.render();
            assert_live_exchange(&messages);
            let text = transcript(&messages);
            assert_eq!(text.matches(repeated).count(), if transfer { 2 } else { 1 });
            assert_eq!(text.contains("[内容受限]"), transfer);
            assert_eq!(text.contains("allowed-detail"), transfer);
            let persisted = messages.len() - transient;
            messages.push(UnifiedMessage::user("retry-suffix"));
            if transfer {
                let tail = &messages[persisted..];
                let fixed = budget.peek_pressure(tail, "system", 10).used_tokens;
                assert!(history.window(&budget, "system", 10, tail, fixed).is_err());
                for ceiling in (0..=110).chain([500]) {
                    let result = history.window(&budget, "system", 10, tail, ceiling);
                    let Ok(fitted) = result else {
                        assert!(ceiling < 500);
                        continue;
                    };
                    let pressure = budget.peek_pressure(&fitted.messages, "system", 10);
                    assert!(pressure.used_tokens <= ceiling, "ceiling {ceiling}");
                    let text = transcript(&fitted.messages);
                    assert_eq!(text.matches(repeated).count(), 2);
                    assert_eq!(text.matches("retry-suffix").count(), 1);
                    assert!(text.contains("session_decompress"));
                }
            }
            let retry = history
                .fit_retry(&budget, "system", 10, messages, persisted, 500)
                .unwrap();
            assert_eq!(!retry.omitted.is_empty(), transfer);
            assert_live_exchange(&retry.messages);
            let pressure = budget.peek_pressure(&retry.messages, "system", 10);
            assert!(pressure.used_tokens <= 500);
            let text = transcript(&retry.messages);
            assert_eq!(text.matches(repeated).count(), if transfer { 2 } else { 1 });
            assert_eq!(text.contains("session_decompress"), transfer);
            assert_eq!(text.matches("retry-suffix").count(), 1);
            assert!(!text.contains("allowed-detail"));
        }
    }
    assert_eq!(
        service.get_events(&id, None, None).await.unwrap().len(),
        log.len()
    );
}

#[tokio::test]
async fn handoff_window_fits_exactly_at_required_prompt_cost() {
    let (service, store, id) = seeded_session(0).await;
    let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string()).unwrap();
    let first = "保留首条 🙂";
    let current = "当前输入";
    service.emit_event(&id, user(0, first).event).await.unwrap();
    let rows = service.get_events(&id, None, None).await.unwrap();
    let first_live_seq = service
        .emit_event(&id, user(0, current).event)
        .await
        .unwrap();
    let snapshot = RequestSnapshot {
        raw: authorized_snapshot(&service, &caller, &id).await.unwrap(),
        events: service.get_events(&id, None, None).await.unwrap(),
        prefix: Some(ModelPrefix {
            first_live_seq,
            rows,
        }),
    };
    let history = RequestHistory::load_snapshot(&service, None, &id, true, caller, store, snapshot)
        .await
        .unwrap();
    let required = [first, current, "retry-suffix"].map(UnifiedMessage::user);
    let tail = &required[2..];
    let budget = small_budget();
    let cost = budget.peek_pressure(&required, "system", 10).used_tokens;
    let fitted = history.window(&budget, "system", 10, tail, cost).unwrap();
    assert_eq!(transcript(&fitted.messages), transcript(&required));
    assert_eq!(
        budget
            .peek_pressure(&fitted.messages, "system", 10)
            .used_tokens,
        cost
    );
    assert!(fitted.omitted.is_empty());
    assert!(history
        .window(&budget, "system", 10, tail, cost - 1)
        .is_err());
}

pub(crate) fn small_budget() -> ContextBudget {
    budget_for(500, 1)
}

fn budget_for(tokens: usize, fresh_tail_count: usize) -> ContextBudget {
    ContextBudget::new(&ContextBudgetConfig {
        token_budget: tokens as u64,
        warning_threshold: 0.7,
        critical_threshold: 0.85,
        token_estimate_ratio: 3.5,
        fresh_tail_count,
        summarizer_input_budget: 48000,
        circuit_breaker_max: 2,
        max_splits: 3,
        fold_nudge_growth_tokens: 50000,
    })
}

pub(crate) async fn switched_session(
    turns: usize,
) -> (
    HandoffFixture,
    AdmittedTurn,
    InProcessActorSessionService,
    ContextFabric,
) {
    let (f, turn) = HandoffFixture::switched().await;
    let (service, store, _) = seeded_session(0).await;
    let mut events = vec![];
    for i in 0..=turns {
        let live = i == turns;
        let run = if live {
            "live".into()
        } else {
            format!("run-{i}")
        };
        let text = if live {
            "new-turn".into()
        } else {
            format!("request {i} about late-secret {}", "q".repeat(180))
        };
        let input = user(0, &text).event;
        let SessionEvent::UserMessage { turn_id, .. } = &input else {
            unreachable!()
        };
        let turn_id = *turn_id;
        let proof = RunHandoff {
            input: HandoffInput::Human,
            seed_turn_id: Some(turn_id),
            agent_id: if live { "second" } else { "main" }.into(),
            revision: u64::from(live),
            owner_user_id: "alice".into(),
        };
        events.extend([
            SessionEvent::SeedProvenance {
                execution: None,
                local_only: false,
                turn_id,
                source_run_id: Some(run.clone()),
                handoff: Some(proof.clone()),
                telecom_provenance: Ordinary,
                loop_wakeup: None,
                at: 0,
            },
            input,
            SessionEvent::RunStarted {
                run_id: run.clone(),
                envelope: Some(RunEnvelopeSnapshot {
                    human_turn_id: Some(turn_id),
                    handoff: Some(proof),
                    ..Default::default()
                }),
                project_root: None,
                workspace_evidence: None,
                telecom_provenance: Ordinary,
                at: 0,
            },
        ]);
        if !live {
            events.push(assistant(0, &format!("answer {i} detail {}", "a".repeat(180))).event);
            events.push(SessionEvent::RunFinished {
                run_id: run,
                outcome: RunOutcome::Completed,
                at: 0,
            });
        }
    }
    service.emit_batch(&f.key, events, None).await.unwrap();
    (f, turn, service, test_fabric(&store))
}

struct RedactHistory;

#[async_trait::async_trait]
impl crate::guardrails::traits::InputGuardrail for RedactHistory {
    fn name(&self) -> &str {
        "redact-history"
    }
    async fn evaluate_input(&self, text: &str) -> crate::guardrails::GuardrailDecision {
        use crate::guardrails::decision::{GuardrailDecision, Replacement};
        if text.contains("late-secret") {
            GuardrailDecision::Sanitize(Replacement {
                text: text.replace("late-secret", "late-correction"),
                source: "test".into(),
            })
        } else {
            GuardrailDecision::Allow
        }
    }
}

#[tokio::test]
async fn handoff_preflight_condenses_only_the_screened_middle_and_screens_the_summary() {
    let _home = IsolatedAlephHome::new();
    let (f, turn, service, fabric) = switched_session(12).await;
    AdmittedTurn::scope(Some(turn), "live".into(), async {
        let registry = GuardrailRegistry::builder()
            .with_input(Arc::new(RedactHistory))
            .build();
        let mut history = RequestHistory::load(&service, Some(&fabric), &f.key)
            .await
            .unwrap();
        history.screen(Some(&registry), None).await.unwrap();
        let (mut messages, tail) = history.render();
        messages.push(UnifiedMessage::user("workspace-suffix"));
        let budget = Mutex::new(small_budget());
        let provider = Arc::new(CapturingProvider::new(
            "<summary>authorized-summary late-secret</summary>",
        ));
        let compactor = ContextCompactor::new(provider.clone(), CompactorConfig::default());
        let prepared = history
            .preflight(
                &service,
                &f.key,
                &mut messages,
                tail + 1,
                Some(&budget),
                "system",
                10,
                Some(&compactor),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(matches!(prepared, Preflight::Ready(_)));
        let prompt = provider.prompt();
        let (_, input) = prompt.split_once("---TRANSCRIPT---\n").unwrap();
        let middle = input.strip_suffix("\n---END---").unwrap();
        assert!(middle.starts_with("assistant: answer 0 detail"));
        assert!(middle.contains("user: request 11 about late-correction"));
        for excluded in [
            "late-secret",
            "request 0 about",
            "answer 11 detail",
            "new-turn",
            "workspace-suffix",
        ] {
            assert!(!middle.contains(excluded), "summarizer received {excluded}");
        }
        assert!(messages[0].transcript_text().contains("request 0 about"));
        assert!(messages[1].is_assistant());
        let text = transcript(&messages);
        assert!(!text.contains("request 1 about"));
        assert!(text.contains("answer 11 detail"));
        assert!(!text.contains("late-secret"));
        assert!(text.contains("authorized-summary late-correction"));
        assert_eq!(text.matches("new-turn").count(), 1);
        assert_eq!(text.matches("workspace-suffix").count(), 1);
        let retry = history
            .window(
                &*budget.lock().await,
                "system",
                10,
                &messages[messages.len() - tail - 1..],
                500,
            )
            .unwrap();
        let pressure = budget
            .lock()
            .await
            .peek_pressure(&retry.messages, "system", 10);
        assert!(pressure.used_tokens <= 500);
        let retry = transcript(&retry.messages);
        assert!(retry.contains("request 0 about late-correction"));
        assert!(retry.contains("answer 11 detail"));
        assert_eq!(retry.matches("new-turn").count(), 1);
        assert_eq!(retry.matches("workspace-suffix").count(), 1);
        assert!(
            retry.contains("authorized-summary late-correction"),
            "{retry}"
        );
        assert!(!retry.contains("late-secret"));
        assert!(history.current(&service, &f.key).await.unwrap());
        assert_eq!(provider.call_count(), 1);
        assert_eq!(
            service.get_events(&f.key, None, None).await.unwrap().len(),
            63
        );
    })
    .await;
}

#[tokio::test]
async fn handoff_revocation_after_screening_reloads_before_disclosing_history() {
    let _home = IsolatedAlephHome::new();
    let (f, turn, service, fabric) = switched_session(12).await;
    AdmittedTurn::scope(Some(turn), "live".into(), async {
        let registry = GuardrailRegistry::builder()
            .with_input(Arc::new(RedactHistory))
            .build();
        let mut history = RequestHistory::load(&service, Some(&fabric), &f.key)
            .await
            .unwrap();
        history.screen(Some(&registry), None).await.unwrap();
        assert!(transcript(&history.render().0).contains("answer 0 detail"));
        let provider = Arc::new(CapturingProvider::new("<summary>safe</summary>"));
        let compactor = ContextCompactor::new(provider.clone(), CompactorConfig::default());
        let budget = Mutex::new(small_budget());
        assert!(
            f.agents
                .set_allowed_users("main", Some(vec!["bob".into()]))
                .await
        );
        let (mut messages, tail) = history.render();
        let result = history
            .preflight(
                &service,
                &f.key,
                &mut messages,
                tail,
                Some(&budget),
                "system",
                10,
                Some(&compactor),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(provider.call_count(), 0);
        assert!(matches!(result, Preflight::Reload));
        let mut reloaded = RequestHistory::load(&service, Some(&fabric), &f.key)
            .await
            .unwrap();
        reloaded.screen_grace(Some(&registry), None).await.unwrap();
        let request = reloaded
            .prepare_grace(
                &service,
                &f.key,
                "finish",
                Some(&budget),
                "system",
                &[],
                Some(&compactor),
                &CancellationToken::new(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(provider.call_count(), 1);
        assert!(provider.prompt().contains("[内容受限]"));
        for text in [provider.prompt(), transcript(&request.messages)] {
            assert!(!text.contains("answer 0 detail"));
            assert!(!text.contains("late-secret"));
        }
        f.agents.remove("second").await.unwrap();
        assert!(reloaded.current(&service, &f.key).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn handoff_rebuilds_long_history_at_warning_pressure() {
    let _home = IsolatedAlephHome::new();
    let (f, turn, service, fabric) = switched_session(11).await;
    AdmittedTurn::scope(Some(turn), "live".into(), async {
        for should_compact in [false, true] {
            let mut history = RequestHistory::load(&service, Some(&fabric), &f.key)
                .await
                .unwrap();
            let (mut messages, tail) = history.render();
            let original = transcript(&messages);
            let used = small_budget().peek_pressure(&messages, "", 0).used_tokens;
            let warning_limit = used * 10 / 7;
            let budget = Mutex::new(budget_for(warning_limit + usize::from(!should_compact), 6));
            let provider = Arc::new(CapturingProvider::new("<summary>fresh summary</summary>"));
            let compactor = ContextCompactor::new(provider.clone(), CompactorConfig::default());
            let result = history
                .preflight(
                    &service,
                    &f.key,
                    &mut messages,
                    tail,
                    Some(&budget),
                    "",
                    0,
                    Some(&compactor),
                    &CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(matches!(result, Preflight::Ready(_)));
            assert_eq!(provider.call_count(), usize::from(should_compact));
            if should_compact {
                assert!(provider.prompt().contains("request 1 about"));
                assert!(messages[1].transcript_text().contains("fresh summary"));
                assert!(transcript(&messages).contains("new-turn"));
            } else {
                assert_eq!(transcript(&messages), original);
            }
        }
    })
    .await;
}

#[tokio::test]
async fn handoff_ten_turns_fit_at_the_full_prompt_limit_and_compact_above_it() {
    let _home = IsolatedAlephHome::new();
    let (f, turn, service, fabric) = switched_session(10).await;
    AdmittedTurn::scope(Some(turn), "live".into(), async {
        let system = "actual system instructions ".repeat(16);
        let tools = 117;
        for over in [false, true] {
            let mut history = RequestHistory::load(&service, Some(&fabric), &f.key)
                .await
                .unwrap();
            let (mut messages, tail) = history.render();
            messages.push(UnifiedMessage::user("workspace-suffix"));
            let original = transcript(&messages);
            let mut rest = original.as_str();
            for i in 0..10 {
                for key in [format!("request {i} about"), format!("answer {i} detail")] {
                    rest = rest.split_once(&key).unwrap().1;
                }
            }
            assert!(rest.contains("new-turn"));
            let used = small_budget()
                .peek_pressure(&messages, &system, tools)
                .used_tokens;
            let budget = Mutex::new(budget_for(used - usize::from(over), 6));
            let provider = Arc::new(CapturingProvider::new("<summary>middle</summary>"));
            let compactor = ContextCompactor::new(provider.clone(), CompactorConfig::default());
            let result = history
                .preflight(
                    &service,
                    &f.key,
                    &mut messages,
                    tail + 1,
                    Some(&budget),
                    &system,
                    tools,
                    Some(&compactor),
                    &CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(matches!(result, Preflight::Ready(_)));
            assert_eq!(provider.call_count(), usize::from(over));
            if over {
                assert!(transcript(&messages).contains("middle"));
                assert!(
                    budget
                        .lock()
                        .await
                        .peek_pressure(&messages, &system, tools)
                        .used_tokens
                        < used
                );
            } else {
                assert_eq!(transcript(&messages), original);
            }
        }
    })
    .await;
}

#[tokio::test]
async fn handoff_rejects_a_summary_that_costs_more_after_framing() {
    let _home = IsolatedAlephHome::new();
    let (f, turn, service, fabric) = switched_session(2).await;
    AdmittedTurn::scope(Some(turn), "live".into(), async {
        let mut history = RequestHistory::load(&service, Some(&fabric), &f.key)
            .await
            .unwrap();
        let (mut messages, tail) = history.render();
        let original = transcript(&messages);
        let middle = small_budget()
            .peek_pressure(&messages[1..3], "", 0)
            .used_tokens;
        let chars = crate::context::budget::pressure::chars_for_token_budget("x", middle - 1);
        let provider = Arc::new(CapturingProvider::new(format!(
            "<summary>{}</summary>",
            "x".repeat(chars)
        )));
        let compactor = ContextCompactor::new(provider.clone(), CompactorConfig::default());
        let result = history
            .preflight(
                &service,
                &f.key,
                &mut messages,
                tail,
                Some(&Mutex::new(small_budget())),
                "system",
                500,
                Some(&compactor),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(matches!(result, Preflight::Ready(_)));
        assert_eq!(provider.call_count(), 1);
        assert_eq!(transcript(&messages), original);
        assert_eq!(transcript(&history.render().0), original);
    })
    .await;
}

struct InsertAfterSnapshot(InProcessActorSessionService);

#[async_trait::async_trait]
impl SessionService for InsertAfterSnapshot {
    async fn raw_snapshot(&self, id: &SessionId) -> Result<RawSnapshot, SessionError> {
        let snapshot = self.0.raw_snapshot(id).await?;
        self.0.emit_event(id, user(0, "inserted").event).await?;
        Ok(snapshot)
    }
    fn raw_store(&self, access: RawStoreAccess) -> Option<Arc<dyn SessionEventStore>> {
        self.0.raw_store(access)
    }
    async fn attach(&self, id: SessionId) -> Result<SessionHandle, SessionError> {
        self.0.attach(id).await
    }
    async fn get_events(
        &self,
        id: &SessionId,
        from: Option<u64>,
        to: Option<u64>,
    ) -> Result<Vec<SessionEventRecord>, SessionError> {
        self.0.get_events(id, from, to).await
    }
    async fn emit_event(&self, id: &SessionId, event: SessionEvent) -> Result<u64, SessionError> {
        self.0.emit_event(id, event).await
    }
    async fn subscribe(
        &self,
        id: &SessionId,
    ) -> Result<tokio::sync::broadcast::Receiver<SessionEventRecord>, SessionError> {
        self.0.subscribe(id).await
    }
    async fn wake(&self, id: &SessionId) -> Result<SessionHandle, SessionError> {
        self.0.wake(id).await
    }
    async fn detach(&self, id: &SessionId) -> Result<(), SessionError> {
        self.0.detach(id).await
    }
}

#[tokio::test]
async fn handoff_insert_during_final_read_reloads_the_new_input() {
    let _home = IsolatedAlephHome::new();
    let (f, turn, service, fabric) = switched_session(1).await;
    AdmittedTurn::scope(Some(turn), "live".into(), async {
        let service = InsertAfterSnapshot(service);
        let history = RequestHistory::load(&service.0, Some(&fabric), &f.key)
            .await
            .unwrap();
        assert!(history.current(&service.0, &f.key).await.unwrap());
        assert!(!history.current(&service, &f.key).await.unwrap());
        let reloaded = RequestHistory::load(&service.0, Some(&fabric), &f.key)
            .await
            .unwrap();
        assert!(reloaded.current(&service.0, &f.key).await.unwrap());
        assert_eq!(
            transcript(&reloaded.render().0).matches("inserted").count(),
            1
        );
    })
    .await;
}

struct RevokeSource(Arc<crate::gateway::agent_instance::AgentRegistry>);

#[async_trait::async_trait]
impl crate::context::fabric::ContextHandler for RevokeSource {
    async fn invoke(
        &self,
        request: crate::context::fabric::ContextCapabilityRequest,
    ) -> Result<crate::context::fabric::ContextTransformResult, String> {
        assert!(request
            .snapshot
            .unwrap()
            .payload
            .to_string()
            .contains("answer 0 detail"));
        assert!(
            self.0
                .set_allowed_users("main", Some(vec!["bob".into()]))
                .await
        );
        Err("unavailable".into())
    }
}

#[tokio::test]
async fn handoff_revocation_inside_plugin_stops_fallback_and_later_plugins() {
    use crate::context::fabric::runtime_task3_tests::{descriptor, handler, registry_for};
    let _home = IsolatedAlephHome::new();
    for phase in [ContextPhase::Compaction, ContextPhase::Preflight] {
        let (f, turn, service, _) = switched_session(12).await;
        AdmittedTurn::scope(Some(turn), "live".into(), async {
            let caller = AuthenticatedCaller::from_host_boundary(f.key.to_key_string()).unwrap();
            let registry = registry_for(
                &caller,
                vec![
                    (
                        "first",
                        descriptor("replace", phase, ContextCapabilityMode::Replace),
                    ),
                    (
                        "later",
                        descriptor("compose", phase, ContextCapabilityMode::Compose),
                    ),
                ],
            );
            let fabric = ContextFabric::builder(registry)
                .policy_store(service.raw_store(RawStoreAccess(())).unwrap())
                .handler("first:replace", Arc::new(RevokeSource(f.agents.clone())))
                .handler(
                    "later:compose",
                    handler(|_| panic!("history sent after revocation")),
                )
                .build();
            let mut history = RequestHistory::load(&service, Some(&fabric), &f.key)
                .await
                .unwrap();
            let (mut messages, tail) = history.render();
            let provider = Arc::new(CapturingProvider::new("<summary>unexpected</summary>"));
            let compactor = ContextCompactor::new(provider.clone(), CompactorConfig::default());
            let result = history
                .preflight(
                    &service,
                    &f.key,
                    &mut messages,
                    tail,
                    Some(&Mutex::new(small_budget())),
                    "system",
                    10,
                    (phase == ContextPhase::Compaction).then_some(&compactor),
                    &CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(provider.call_count(), 0);
            assert!(matches!(result, Preflight::Reload));
        })
        .await;
    }
}

#[cfg(test)]
impl crate::providers::AiProvider for RevokeSource {
    fn process(
        &self,
        payload: crate::providers::adapter::RequestPayload<'_>,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = crate::error::Result<crate::providers::adapter::ProviderResponse>,
                > + Send
                + '_,
        >,
    > {
        assert!(payload.messages[0]
            .text_content()
            .contains("answer 0 detail"));
        Box::pin(async move {
            assert!(
                self.0
                    .set_allowed_users("main", Some(vec!["bob".into()]))
                    .await
            );
            Err(crate::error::AlephError::provider(
                "connection reset by peer".to_string(),
            ))
        })
    }
    fn name(&self) -> &str {
        "handoff-revoking-summary"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

#[tokio::test]
async fn handoff_revocation_inside_cheap_summarizer_stops_main_provider_retry() {
    let _home = IsolatedAlephHome::new();
    let (f, turn, service, fabric) = switched_session(12).await;
    AdmittedTurn::scope(Some(turn), "live".into(), async {
        let mut history = RequestHistory::load(&service, Some(&fabric), &f.key)
            .await
            .unwrap();
        let provider = Arc::new(CapturingProvider::new("<summary>unexpected</summary>"));
        let compactor = ContextCompactor::new(provider.clone(), CompactorConfig::default())
            .with_cheap_provider(Some(Arc::new(RevokeSource(f.agents.clone()))));
        let prepared = history
            .prepare_grace(
                &service,
                &f.key,
                "finish",
                Some(&Mutex::new(small_budget())),
                "system",
                &[],
                Some(&compactor),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(prepared.is_none());
        assert_eq!(provider.call_count(), 0);
    })
    .await;
}

#[tokio::test]
async fn local_only_handoff_summary_skips_cheap_and_blocks_authorized_cloud_fallback() {
    use crate::providers::{
        failover::FailoverNode,
        session_model_handle::{with_test_selectable_models, SelectableModelsSnapshot},
        FailoverConfig, FailoverHealth, FailoverProvider, MockError, MockProvider, StaticDefault,
    };

    const LOCAL: &str = "codex-mini-latest";
    const CLOUD: &str = "claude-sonnet-5.5";
    let _home = IsolatedAlephHome::new();
    let (f, turn, service, fabric) = switched_session(12).await;
    let mut cfg = crate::Config::default();
    let mut relay = crate::ProviderConfig::test_config(LOCAL);
    relay.base_url = Some("http://127.0.0.1:1234/v1".into());
    cfg.providers.insert("relay".into(), relay);
    cfg.providers
        .insert("cloud".into(), crate::ProviderConfig::test_config(CLOUD));
    let names = std::collections::BTreeSet::from(["relay".into(), "cloud".into()]);
    let project = |cfg: &crate::Config| {
        SelectableModelsSnapshot::from_config(cfg, names.clone(), &names, |_| true)
    };
    let grant = project(&cfg)
        .mount_grant(&aleph_protocol::providers::ModelTarget {
            provider: "cloud".into(),
            model: CLOUD.into(),
        })
        .unwrap();
    cfg.fallback_provider = Some(toml::from_str("selection = 'automatic'").unwrap());
    cfg.fallback_provider
        .as_mut()
        .unwrap()
        .automatic_grants
        .push(grant);

    AdmittedTurn::scope(Some(turn), "live".into(), async {
        // Exercise both cloud routes without restrictions before blocking them together.
        for (local_only, use_cheap) in [(false, true), (false, false), (true, true)] {
            let mut history = RequestHistory::load(&service, Some(&fabric), &f.key)
                .await
                .unwrap();
            let (mut messages, tail) = history.render();
            let local = MockProvider::new("")
                .with_name("relay")
                .with_error(MockError::Provider("HTTP 429 too many requests".into()));
            let cheap = Arc::new(CapturingProvider::new("<summary>cheap</summary>"));
            let cloud = Arc::new(CapturingProvider::new("<summary>cloud</summary>"));
            let health = FailoverHealth::default();
            let main = FailoverProvider::new(
                Arc::new(StaticDefault::new(Arc::new(local))),
                vec![FailoverNode {
                    name: "cloud".into(),
                    models: vec![CLOUD.into()],
                    provider: cloud.clone(),
                }],
                [("relay".into(), vec![LOCAL.into()])].into(),
                health.clone(),
                FailoverConfig {
                    max_retries: 0,
                    ..Default::default()
                },
            )
            .with_published_policy();
            let mut compactor = ContextCompactor::new(Arc::new(main), CompactorConfig::default());
            if use_cheap {
                compactor = compactor.with_cheap_provider(Some(cheap.clone()));
            }
            let compactor = compactor.with_local_only(local_only);
            let result = with_test_selectable_models(
                Some(project(&cfg)),
                history.preflight(
                    &service,
                    &f.key,
                    &mut messages,
                    tail,
                    Some(&Mutex::new(small_budget())),
                    "system",
                    0,
                    Some(&compactor),
                    &CancellationToken::new(),
                ),
            )
            .await
            .unwrap();
            assert!(matches!(result, Preflight::Ready(_)));
            let local_failed = health
                .snapshot()
                .await
                .iter()
                .any(|entry| entry.provider == "relay" && entry.failure_count == 1);
            assert_eq!(local_failed, local_only || !use_cheap);
            assert_eq!(cheap.call_count(), usize::from(!local_only && use_cheap));
            assert_eq!(cloud.call_count(), usize::from(!local_only && !use_cheap));
            if !local_only {
                let summary = if use_cheap { &cheap } else { &cloud };
                assert!(summary.prompt().contains("answer 0 detail"));
            }
        }
    })
    .await;
}
