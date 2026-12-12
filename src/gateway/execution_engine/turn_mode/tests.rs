use super::super::tests::{gate_test_request, test_engine};
use super::*;
use crate::gateway::router::SessionKey;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Model(&'static str, AtomicUsize);

#[async_trait::async_trait]
impl ModeModel for Model {
    async fn decide(&self, _: &str) -> Result<String, String> {
        self.1.fetch_add(1, Ordering::Relaxed);
        if self.0 == "stall" {
            std::future::pending::<()>().await;
        }
        Ok(self.0.into())
    }
}

fn human() -> RunRequest {
    let mut request = gate_test_request(&SessionKey::main("main"), "personal");
    request.input = "继续".into();
    mark_user_turn(&mut request.metadata);
    request
}

async fn run(
    request: &RunRequest,
    model: &Model,
    cancel: &CancellationToken,
) -> Result<Decision, ExecutionError> {
    let choice = test_engine().resolve_turn_mode(request).await;
    decide(
        request,
        choice,
        None,
        model,
        cancel,
        Instant::now() + Duration::from_secs(10),
    )
    .await
}

#[test]
fn precedence_is_requested_then_stored_then_global() {
    use ModeChoice::{Auto, Fixed};
    assert_eq!(resolve_session_mode(Auto, None, None), Auto);
    assert_eq!(
        resolve_session_mode(Auto, None, Some(Fixed(SessionMode::Work))),
        Fixed(SessionMode::Work)
    );
    assert_eq!(
        resolve_session_mode(
            Fixed(SessionMode::Chat),
            Some(Auto),
            Some(Fixed(SessionMode::Code))
        ),
        Auto
    );
}

#[tokio::test]
async fn mode_route_only_for_new_human_turns() {
    let model = Model("design", AtomicUsize::new(0));
    let cancel = CancellationToken::new();
    let mut request = human();
    assert_eq!(
        run(&request, &model, &cancel).await.unwrap().mode,
        SessionMode::Design
    );
    request
        .metadata
        .insert(MODE_SESSION_KEY.into(), "work".into());
    assert_eq!(
        run(&request, &model, &cancel).await.unwrap().mode,
        SessionMode::Work
    );
    request
        .metadata
        .insert(MODE_SESSION_KEY.into(), "code".into());
    request.metadata.insert("resume".into(), "true".into());
    assert_eq!(
        run(&request, &model, &cancel).await.unwrap().mode,
        SessionMode::Code
    );
    request.metadata.remove(MODE_SESSION_KEY);
    assert_eq!(
        run(&request, &model, &cancel).await.unwrap().mode,
        SessionMode::Chat
    );
    for task in [
        crate::teams::run_mode::TEAM_CHAT_TASK_TYPE,
        crate::teams::run_mode::TEAM_TASK_TASK_TYPE,
    ] {
        request.session_key = SessionKey::task("main", task, "task-1");
        assert_eq!(
            run(&request, &model, &cancel).await.unwrap().mode,
            SessionMode::Work
        );
    }
    let mut background = human();
    background.metadata.clear();
    assert_eq!(
        run(&background, &model, &cancel).await.unwrap().mode,
        SessionMode::Work
    );
    background
        .metadata
        .insert(INHERITED_MODE.into(), "design".into());
    assert_eq!(
        run(&background, &model, &cancel).await.unwrap().mode,
        SessionMode::Design
    );
    assert_eq!(model.1.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn mode_route_failure_is_visible_and_cancel_is_terminal() {
    let request = human();
    let cancel = CancellationToken::new();
    for output in ["auto", "work and code", "stall"] {
        let model = Model(output, AtomicUsize::new(0));
        let decision = run(&request, &model, &cancel).await.unwrap();
        assert_eq!(decision.mode, SessionMode::Chat);
        assert_eq!(
            decision.reason.as_deref(),
            Some(if output == "stall" {
                "timeout"
            } else {
                "invalid_output"
            })
        );
        assert_eq!(model.1.load(Ordering::Relaxed), 1);
    }
    cancel.cancel();
    let model = Model("work", AtomicUsize::new(0));
    assert!(matches!(
        run(&request, &model, &cancel).await,
        Err(ExecutionError::Cancelled)
    ));
    assert_eq!(model.1.load(Ordering::Relaxed), 0);
}

#[test]
fn mode_route_context_is_visible_bounded_text() {
    let mut request = human();
    request.input = "新".repeat(10000);
    let msg = |role, content: &str| SessionMessage {
        role,
        content: content.into(),
        timestamp: chrono::Utc::now(),
        metadata: None,
    };
    let messages = [
        msg(MessageRole::User, "old"),
        msg(MessageRole::Assistant, "old answer"),
        msg(MessageRole::User, "last"),
        msg(MessageRole::Tool, "secret result"),
        msg(MessageRole::System, "secret instructions"),
        msg(MessageRole::Assistant, "visible"),
        msg(MessageRole::User, &request.input),
    ];
    let value = route_context(&request, &messages, Some(SessionMode::Design));
    assert!(!value.contains("old") && !value.contains("secret"));
    assert!(value.contains("last") && value.contains("visible") && value.contains("design"));
    assert!(value.chars().count() < 5000);
}
