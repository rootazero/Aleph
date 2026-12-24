use std::collections::VecDeque;
use std::time::Duration;

use aleph_harness_runtime::{
    Completion, HarnessLoop, HarnessRunRequest, Limit, Turn, TurnDriver, TurnError,
};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Script {
    turns: VecDeque<Turn<&'static str>>,
    errors: VecDeque<usize>,
    attached: Vec<&'static str>,
    reads: Vec<&'static str>,
    limits: Vec<Limit>,
    resets: usize,
    warnings: usize,
    followup: bool,
    unreadable_tail: bool,
    history: Vec<u8>,
}

#[async_trait]
impl TurnDriver for Script {
    type Session = &'static str;
    type Error = &'static str;

    async fn attach(&mut self, session: &&'static str) -> Option<u64> {
        self.attached.push(*session);
        Some(if *session == "child" { 2 } else { 17 })
    }

    async fn reset_prompt_boundary(&mut self) {
        self.resets += 1;
    }
    async fn stall_elapsed(&mut self) -> Option<Duration> {
        None
    }
    async fn record_activity(&mut self) {}
    fn cancelled(&mut self) -> Self::Error {
        "cancelled"
    }

    async fn advance(
        &mut self,
        _: aleph_harness_runtime::TurnContext<'_, Self::Session>,
    ) -> Result<Turn<Self::Session>, TurnError<Self::Error>> {
        if !self.history.is_empty() {
            std::hint::black_box(self.history.iter().fold(0u64, |n, b| n + *b as u64));
        }
        Ok(self.turns.pop_front().expect("ran an unexpected turn"))
    }

    async fn tool_errors_in_turn(&mut self, session: &&'static str) -> Result<usize, Self::Error> {
        self.reads.push(*session);
        if self.unreadable_tail {
            return Err("tail unreadable");
        }
        Ok(self
            .errors
            .pop_front()
            .expect("read an unexpected turn tail"))
    }

    async fn warn_consecutive_failures(&mut self, _session: &&'static str) {
        self.warnings += 1;
    }
    fn hit_limit(&mut self) -> bool {
        false
    }
    async fn has_unanswered_user_message(&mut self, _session: &&'static str) -> bool {
        std::mem::take(&mut self.followup)
    }
    async fn finish_limit(
        &mut self,
        _session: &&'static str,
        _iterations: usize,
        reason: Limit,
        _cancel: &CancellationToken,
    ) {
        self.limits.push(reason);
    }
}

#[tokio::test]
#[ignore = "release timing via qa/harness/benchmark.py"]
async fn measure_control() {
    for (case, steps, bytes) in [
        ("answer", 0, 0),
        ("tool", 1, 0),
        ("retry", 2, 0),
        ("many", 32, 0),
        ("history", 1, 131072),
    ] {
        for i in 0..1100 {
            let mut script = Script {
                history: vec![42; bytes],
                ..Default::default()
            };
            for j in 0..steps {
                let failed = case == "retry" && j == 0;
                script
                    .turns
                    .push_back(next(usize::from(!failed), false, None));
                script.errors.push_back(usize::from(failed));
            }
            script.turns.push_back(Turn::Done);
            let cancel = CancellationToken::new();
            let start = std::time::Instant::now();
            let out = HarnessLoop
                .run(request(), &mut script, &cancel)
                .await
                .unwrap();
            let ns = start.elapsed().as_nanos();
            assert_eq!(out.iterations, steps);
            assert_eq!(out.result, Ok(Completion::Completed));
            if i >= 100 {
                println!("sample {case} {ns} {steps}");
            }
        }
    }
}

#[test]
fn phases_are_bound_to_the_model_turn() {
    let mut phases = aleph_harness_runtime::TurnOrder::default();
    assert!(!phases.tools(4));
    assert!(phases.model(4));
    assert!(!phases.model(5));
    assert!(!phases.tools(5));
    assert!(phases.tools(4));
    assert!(!phases.tools(4));
}

#[tokio::test]
async fn followup_during_answer() {
    let mut script = Script {
        turns: [Turn::Done, Turn::Done].into(),
        followup: true,
        ..Script::default()
    };
    let outcome = HarnessLoop
        .run(request(), &mut script, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(outcome.iterations, 1);
    assert!(script.turns.is_empty());
}

fn request() -> HarnessRunRequest<&'static str> {
    HarnessRunRequest {
        session: "parent",
        max_iterations: None,
        consecutive_failure_cap: Some(2),
        verifier_veto_cap: 1,
    }
}

fn next(executed: usize, vetoed: bool, split_child: Option<&'static str>) -> Turn<&'static str> {
    Turn::Continue {
        executed,
        vetoed,
        split_child,
    }
}

#[tokio::test]
async fn split_reattaches_and_preserves_failure_streak_with_child_boundary() {
    let mut script = Script {
        turns: [
            next(0, false, None),
            next(0, false, Some("child")),
            next(0, false, None),
        ]
        .into(),
        errors: [2, 1].into(),
        ..Script::default()
    };
    let outcome = HarnessLoop
        .run(request(), &mut script, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(script.attached, ["parent", "child"]);
    assert_eq!(script.reads, ["parent", "child"]);
    assert_eq!(script.resets, 1);
    assert_eq!(script.warnings, 1);
    assert_eq!(script.limits, [Limit::ConsecutiveFailures(2)]);
    assert_eq!(outcome.session, "child");
    assert_eq!(outcome.reply_boundary, Some(2));
    assert_eq!(outcome.result, Ok(Completion::HitLimit));
}

#[tokio::test]
async fn verifier_precedes_iteration_cap_and_skips_tool_tail() {
    let mut script = Script {
        turns: [next(3, true, None)].into(),
        ..Script::default()
    };
    let mut request = request();
    request.max_iterations = Some(1);
    let outcome = HarnessLoop
        .run(request, &mut script, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(outcome.tool_calls, 3);
    assert_eq!(outcome.result, Ok(Completion::HitLimit));
    assert_eq!(script.limits, [Limit::VerifierVeto(1)]);
    assert!(script.reads.is_empty());
}

#[tokio::test]
async fn pending_followup_counts_towards_limit_and_cancel_stops_before_turn() {
    let mut script = Script {
        turns: [Turn::Done].into(),
        followup: true,
        ..Script::default()
    };
    let mut request = request();
    request.max_iterations = Some(1);
    let cancel = CancellationToken::new();
    let outcome = HarnessLoop
        .run(request.clone(), &mut script, &cancel)
        .await
        .unwrap();
    assert_eq!(outcome.iterations, 1);
    assert_eq!(script.limits, [Limit::Iterations(1)]);
    cancel.cancel();
    let outcome = HarnessLoop
        .run(request, &mut script, &cancel)
        .await
        .unwrap();
    assert_eq!(outcome.result, Err("cancelled"));
}

#[tokio::test]
async fn an_unreadable_turn_tail_still_returns_the_outcome() {
    let mut script = Script {
        turns: VecDeque::from([next(1, false, None)]),
        unreadable_tail: true,
        ..Script::default()
    };

    let outcome = HarnessLoop
        .run(request(), &mut script, &CancellationToken::new())
        .await
        .expect("the run's outcome reaches the caller");

    assert_eq!(outcome.result, Err("tail unreadable"));
    assert_eq!(outcome.iterations, 1);
    assert_eq!(outcome.reply_boundary, Some(17));
}
