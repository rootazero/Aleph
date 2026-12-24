use aleph_harness_runtime::*;
use std::collections::VecDeque;

#[derive(Default)]
struct Fake {
    replies: VecDeque<Reply>,
    batches: Vec<Vec<Call>>,
    results: Option<Vec<Observation>>,
}

#[async_trait]
impl Model for Fake {
    async fn respond(&mut self, request: Request<'_>) -> Result<Reply, Error> {
        let reply = self.replies.pop_front().expect("unexpected model call");
        if !reply.text.is_empty() {
            request.emit(&reply.text);
        }
        Ok(reply)
    }
}

#[async_trait]
impl Tools for Fake {
    fn catalog(&self) -> &[Tool] {
        &[]
    }
    async fn execute(&mut self, batch: Batch<'_>) -> Result<Vec<Observation>, Error> {
        self.batches.push(batch.calls.to_vec());
        Ok(self
            .results
            .take()
            .unwrap_or_else(|| batch.calls.iter().rev().map(|c| ok(&c.id)).collect()))
    }
}
fn ok(id: &str) -> Observation {
    Observation {
        id: id.into(),
        result: Ok("done".into()),
    }
}
fn script(ids: &[&str]) -> Fake {
    Fake {
        replies: [
            Reply {
                text: "checking".into(),
                calls: ids
                    .iter()
                    .enumerate()
                    .map(|(i, id)| Call {
                        id: id.to_string(),
                        name: "read".into(),
                        arguments: i.into(),
                    })
                    .collect(),
                ..Reply::default()
            },
            Reply {
                text: "finished".into(),
                ..Reply::default()
            },
        ]
        .into(),
        ..Fake::default()
    }
}
#[tokio::test]
async fn text_and_calls() {
    let deltas = std::sync::Mutex::new(String::new());
    let mut tools = Fake::default();
    let output = HarnessLoop
        .run_agent(
            &mut script(&["a", "b"]),
            &mut tools,
            "go",
            Options {
                on_delta: Some(&|s| deltas.lock().unwrap().push_str(s)),
                ..Options::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(deltas.into_inner().unwrap(), "checkingfinished");
    assert_eq!(tools.batches.len(), 1);
    assert_eq!(output.tool_calls, 2);
    assert!(matches!(&output.messages[2], Message::Tool(o) if o.id=="a"));
    assert!(matches!(&output.messages[3], Message::Tool(o) if o.id=="b"));
}
#[tokio::test]
async fn mismatched_results() {
    for results in [
        vec![],
        vec![ok("x")],
        vec![ok("a"), ok("a")],
        vec![ok("a"), ok("x")],
    ] {
        let mut tools = Fake {
            results: Some(results),
            ..Fake::default()
        };
        assert!(matches!(
            HarnessLoop
                .run_agent(&mut script(&["a"]), &mut tools, "go", Options::default())
                .await,
            Err(Error::Protocol(_))
        ));
        assert_eq!(tools.batches.len(), 1);
    }
}
#[tokio::test]
async fn same_id_conflict() {
    let mut tools = Fake::default();
    assert!(matches!(
        HarnessLoop
            .run_agent(
                &mut script(&["a", "a"]),
                &mut tools,
                "go",
                Options::default()
            )
            .await,
        Err(Error::Protocol(_))
    ));
    assert!(tools.batches.is_empty());
}
#[tokio::test]
async fn cancel_and_budget() {
    let mut tools = Fake::default();
    let opts = Options::default();
    opts.cancel.cancel();
    assert!(matches!(
        HarnessLoop
            .run_agent(&mut script(&["a"]), &mut tools, "go", opts)
            .await,
        Err(Error::Cancelled)
    ));
    for limit in [0, 1] {
        let result = HarnessLoop
            .run_agent(
                &mut script(&["a"]),
                &mut tools,
                "go",
                Options {
                    max_iterations: Some(limit),
                    ..Options::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(result.completion, Completion::HitLimit);
        assert_eq!(tools.batches.len(), limit);
    }
}
fn catalog() -> Vec<Tool> {
    vec![Tool {
        name: "read".into(),
        description: String::new(),
        schema: serde_json::Value::Null,
    }]
}

#[tokio::test]
async fn sequential_rejects_an_unadvertised_call_without_entering_the_handler() {
    let mut tools = Sequential::new(vec![], |call: Call| std::future::ready(ok(&call.id)));
    let output = HarnessLoop
        .run_agent(
            &mut script(&["outside"]),
            &mut tools,
            "go",
            Options::default(),
        )
        .await
        .unwrap();
    assert!(
        matches!(&output.messages[2], Message::Tool(o) if matches!(o.result, Err(Failure::Denied(_))))
    );
}

#[tokio::test]
async fn cancellation_during_a_pending_tool_preserves_the_reservation() {
    let opts = Options {
        session: Some("same".into()),
        ..Options::default()
    };
    let stop = opts.cancel.clone();
    let mut entered = 0;
    let mut tools = Sequential::new(catalog(), |_: Call| {
        entered += 1;
        stop.cancel();
        std::future::pending::<Observation>()
    });
    let mut initial = script(&["first"]);
    let first = HarnessLoop.run_agent(&mut initial, &mut tools, "go", opts);
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), first)
        .await
        .expect("did not stop");
    assert!(matches!(result, Err(Error::Cancelled)));
    let retry = Options {
        session: Some("same".into()),
        first_turn: 1,
        ..Options::default()
    };
    let next = HarnessLoop
        .run_agent(&mut script(&["next"]), &mut tools, "go", retry)
        .await
        .unwrap();
    assert!(
        matches!(&next.messages[2], Message::Tool(o) if matches!(o.result, Err(Failure::OutcomeUnknown)))
    );
    assert_eq!(entered, 1);
}

#[tokio::test]
async fn continuation_stays_out_of_output_and_debug_logs() {
    let mut model = script(&["check"]);
    let reply = model.replies.front_mut().unwrap();
    reply.continuation = Some(serde_json::json!("secret-sentinel").into());
    assert!(!format!("{reply:?}").contains("secret-sentinel"));
    let output = HarnessLoop
        .run_agent(&mut model, &mut Fake::default(), "go", Options::default())
        .await
        .unwrap();
    assert!(matches!(&output.messages[1], Message::Assistant(r) if r.continuation.is_none()));
    assert!(!format!("{output:?}").contains("secret-sentinel"));
}

#[tokio::test]
async fn empty_response_is_not_completion() {
    let mut model = Fake {
        replies: [Reply {
            text: " \n".into(),
            ..Reply::default()
        }]
        .into(),
        ..Fake::default()
    };
    let result = HarnessLoop
        .run_agent(&mut model, &mut Fake::default(), "go", Options::default())
        .await;
    assert!(matches!(
        result,
        Err(Error::Protocol("empty model response"))
    ));
}

#[tokio::test]
async fn sequential_refuses_unknown_and_withheld_replay() {
    for failure in [Failure::OutcomeUnknown, Failure::OutputWithheld] {
        let mut model = script(&["again"]);
        model
            .replies
            .push_front(script(&["first"]).replies.pop_front().unwrap());
        let mut failure = Some(failure);
        let mut tools = Sequential::new(catalog(), |call: Call| {
            std::future::ready(Observation {
                id: call.id,
                result: Err(failure.take().expect("unexpected second entry")),
            })
        });
        let result = HarnessLoop
            .run_agent(&mut model, &mut tools, "go", Options::default())
            .await
            .unwrap();
        assert!(
            matches!(&result.messages[4], Message::Tool(o) if matches!(o.result, Err(Failure::OutcomeUnknown)))
        );
    }
}

#[tokio::test]
async fn revoked_retry() {
    let mut model = script(&["a"]);
    model
        .replies
        .push_front(script(&["first"]).replies.pop_front().unwrap());
    let mut executions = 0;
    let mut attempts = 0;
    let mut tools = Sequential::new(catalog(), |call: Call| {
        attempts += 1;
        let result = if attempts == 1 {
            executions += 1;
            Err(Failure::Rejected("precondition".into()))
        } else {
            Err(Failure::Denied("revoked".into()))
        };
        std::future::ready(Observation {
            id: call.id,
            result,
        })
    });
    let result = HarnessLoop
        .run_agent(&mut model, &mut tools, "go", Options::default())
        .await
        .unwrap();
    assert_eq!(executions, 1);
    assert_eq!(attempts, 2);
    assert!(
        matches!(&result.messages[4],Message::Tool(o) if matches!(o.result,Err(Failure::Denied(_))))
    );
}
