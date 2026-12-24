use aleph_harness_runtime::*;

struct Local;

#[async_trait]
impl Model for Local {
    async fn respond(&mut self, request: Request<'_>) -> Result<Reply, Error> {
        let tools = &request.tools[0];
        let id = match request.messages.last() {
            Some(Message::User(_)) => "first",
            Some(Message::Tool(Observation {
                result: Err(Failure::Retryable(_)),
                ..
            })) => "retry",
            Some(Message::Tool(Observation {
                result: Ok(value), ..
            })) => {
                return Ok(Reply {
                    text: value.to_string(),
                    ..Reply::default()
                })
            }
            _ => return Err(Error::Model("unexpected history".into())),
        };
        Ok(Reply {
            calls: vec![Call {
                id: id.into(),
                name: tools.name.clone(),
                arguments: Value::Null,
            }],
            ..Reply::default()
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut attempts = 0;
    let mut tools = Sequential::new(
        vec![Tool {
            name: "check".into(),
            description: "Check local fixture".into(),
            schema: Value::Null,
        }],
        |call: Call| {
            attempts += 1;
            let result = match call.name.as_str() {
                "check" if attempts == 1 => Err(Failure::Retryable("busy".into())),
                "check" => Ok(Value::Bool(true)),
                _ => Err(Failure::Denied("unknown tool".into())),
            };
            std::future::ready(Observation {
                id: call.id,
                result,
            })
        },
    );
    let output = HarnessLoop
        .run_agent(&mut Local, &mut tools, "check", Options::default())
        .await
        .unwrap();
    assert_eq!(attempts, 2);
    assert!(
        matches!(output.messages.last(), Some(Message::Assistant(reply)) if reply.text=="true")
    );
}
