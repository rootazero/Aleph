use super::*;
use crate::gateway::{
    btw::side_key_for,
    busy_queue,
    handlers::flow_admin::tests::mk_test_orchestrator,
    handoff::{AdmittedTurn, HandoffFixture},
};
use crate::session::events::{MessageContent, RunOutcome, SessionEvent};
use aleph_protocol::chat_handoff::SwitchAgent;

async fn answer_side_question(service: &dyn crate::session::SessionService, side: &SessionKey) {
    let turn_id = uuid::Uuid::new_v4();
    let text = |value: &str| MessageContent {
        text: value.into(),
        blocks: vec![],
        thinking: None,
        thinking_signature: None,
    };
    let [start, question] = SessionEvent::user_turn(turn_id, text("/btw why?"), None, 0);
    for event in [
        start,
        question,
        SessionEvent::AssistantMessage {
            turn_id,
            content: text("side answer"),
            usage: None,
            at: 0,
            model: None,
            model_provider: None,
            model_generation: None,
        },
        SessionEvent::RunFinished {
            run_id: "answered".into(),
            outcome: RunOutcome::Completed,
            at: 0,
        },
    ] {
        service.emit_event(side, event).await.unwrap();
    }
}

#[derive(Clone, Copy)]
enum Change {
    SwitchBack,
    Purge,
    Unchanged,
}

async fn attempt(input: &str, change: Change) {
    let (fixture, turn) = HandoffFixture::switched().await;
    let main = &fixture.key;
    let key = main.to_key_string();
    let side = side_key_for(main);
    let lane = side.to_key_string();
    let agent = fixture.agents.get("second").await.unwrap();
    let store = agent.session_store();
    let engine = test_engine_with_config(ExecutionEngineConfig {
        max_runs_per_agent: Some(1),
        ..Default::default()
    });
    let registry = &engine.session_run_registry;
    let orchestrator = mk_test_orchestrator();
    let log = &orchestrator.session_service;
    assert!(engine.orchestrator_cell().set(orchestrator.clone()).is_ok());
    answer_side_question(log.as_ref(), &side).await;
    let run_id = uuid::Uuid::new_v4().to_string();
    let mut request = gate_test_request(main, &run_id);
    request.input = input.into();
    let emitter = Arc::new(TestEmitter::new());
    let _ticket = busy_queue::register(&lane, 2, &run_id).unwrap();
    let next = busy_queue::register(&lane, 2, "next").unwrap();
    let _cap = engine.concurrency.try_acquire(agent.id()).unwrap();
    let mut run = Box::pin(AdmittedTurn::scope(
        Some(turn),
        run_id.clone(),
        engine.execute(request, agent, emitter.clone()),
    ));
    let lock = registry.lock_admission(&key).await;
    assert!(futures::poll!(&mut run).is_pending());
    assert!(registry.run_id_for(&lane).is_none());
    assert!(!next.is_front());
    match change {
        Change::SwitchBack => {
            for (expected_revision, target) in [(1, "main"), (2, "second")] {
                store
                    .switch_chat_agent(&SwitchAgent {
                        session_key: key.clone(),
                        agent_id: target.into(),
                        expected_revision,
                        request_id: uuid::Uuid::new_v4().to_string(),
                    })
                    .await
                    .unwrap();
            }
        }
        Change::Purge => {
            busy_queue::purge(&lane);
        }
        Change::Unchanged => assert!(registry.try_claim(main, "main-busy")),
    }
    drop(lock);
    match change {
        Change::SwitchBack | Change::Purge => {
            assert!(matches!(run.await, Err(ExecutionError::Cancelled)));
            assert!(registry.run_id_for(&lane).is_none());
            assert!(busy_queue::waiting_since(&lane, &run_id).is_some());
            let events = emitter.get_events().await;
            assert!(matches!(
                events.as_slice(),
                [StreamEvent::RunError {
                    run_id: id, error_code: Some(code), session_key: Some(scope), ..
                }] if id == &run_id && code == "CANCELLED" && scope == &key
            ));
        }
        Change::Unchanged if input == "/btw promote" => {
            run.await.unwrap();
            assert!(next.is_front());
            let events = emitter.get_events().await;
            assert!(
                matches!(events.as_slice(), [StreamEvent::RunAccepted { run_id: id, .. }, StreamEvent::RunComplete { run_id: done, .. }] if id == &run_id && done == &run_id)
            );
            let history = log.get_events(main, None, None).await.unwrap();
            assert!(
                matches!(history.as_slice(), [row] if matches!(&row.event, SessionEvent::UserMessage { content, synthetic: true, .. } if content.text.contains("side answer")))
            );
            registry.release(main, "main-busy");
            return;
        }
        Change::Unchanged => {
            while engine.get_status(&run_id).await.is_none() {
                assert!(futures::poll!(&mut run).is_pending());
                tokio::task::yield_now().await;
            }
            assert_eq!(registry.run_id_for(&lane).as_deref(), Some(run_id.as_str()));
            assert!(next.is_front());
            let mut clear = Box::pin(registry.lock_session_for_clear(&key));
            assert!(futures::poll!(&mut clear).is_pending());
            assert!(registry.clearing_run(main, "main-busy"));
            assert!(registry.clearing_run(&side, &run_id));
            drop(registry.lock_admission(&key).await);
            drop(registry.lock_admission(&lane).await);
            registry.release(main, "main-busy");
            assert!(futures::poll!(&mut clear).is_pending());
            assert!(matches!(run.await, Err(ExecutionError::Cancelled)));
            drop(clear.await.unwrap());
            assert!(registry.run_id_for(&lane).is_none());
        }
    }
    assert!(log.get_events(main, None, None).await.unwrap().is_empty());
}

async fn check(input: &str, change: Change) {
    tokio::time::timeout(std::time::Duration::from_secs(5), attempt(input, change))
        .await
        .unwrap();
}

#[tokio::test]
async fn switch_back_invalidates_the_original_side_ticket() {
    check("/btw why?", Change::SwitchBack).await;
}

#[tokio::test]
async fn switch_back_prevents_promote_from_writing_to_main() {
    check("/btw promote", Change::SwitchBack).await;
}

#[tokio::test]
async fn revoked_side_ticket_neither_registers_nor_promotes() {
    check("/btw why?", Change::Purge).await;
    check("/btw promote", Change::Purge).await;
}

#[tokio::test]
async fn busy_main_allows_the_side_run_and_clear_drains_it() {
    check("/btw why?", Change::Unchanged).await;
}

#[tokio::test]
async fn busy_main_allows_one_promote_and_releases_the_next_ticket() {
    check("/btw promote", Change::Unchanged).await;
}
