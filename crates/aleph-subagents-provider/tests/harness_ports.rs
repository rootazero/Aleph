use std::time::Duration;

use aleph_protocol::subagents_provider::{
    CallId, ChildHandle, ChildIdentity, ChildOutcome, ChildPhase, ChildScope, CoreMessage,
    ExecutionSettings, GenerationId, HarnessOperation, HarnessReply, HostOperation, HostResult,
    ModelDelta, ModelTarget, ProviderFault, ProviderMessage, StartChild, TurnPhase,
};
use aleph_subagents_provider_ipc::{connect_core, CoreConnection};
use tokio::task::JoinHandle;
use uuid::Uuid;

const DEADLINE: Duration = Duration::from_secs(3);

async fn connect() -> (
    CoreConnection,
    JoinHandle<std::io::Result<()>>,
    GenerationId,
) {
    let (core, worker) = tokio::io::duplex(4096);
    let (reader, writer) = tokio::io::split(worker);
    let task = tokio::spawn(aleph_subagents_provider::serve(reader, writer, DEADLINE));
    let (reader, writer) = tokio::io::split(core);
    let generation = GenerationId {
        core_instance: Uuid::from_u128(5),
        sequence: 4,
    };
    let connection = connect_core(reader, writer, generation, DEADLINE)
        .await
        .unwrap();
    (connection, task, generation)
}

fn request() -> StartChild {
    StartChild {
        child: ChildIdentity {
            handle: ChildHandle(Uuid::from_u128(1)),
            request_id: "request".into(),
        },
        scope: ChildScope::Run {
            session: "root".into(),
            run_id: "parent".into(),
        },
        input: "hello".into(),
        settings: ExecutionSettings {
            max_turns: Some(4),
            timeout_ms: 10_000,
            consecutive_failure_cap: Some(4),
            verifier_veto_cap: 2,
            model: ModelTarget {
                provider: "test".into(),
                model: "fake".into(),
                supports_streaming: true,
            },
            tools: Vec::new(),
        },
    }
}

async fn next(connection: &mut CoreConnection) -> ProviderMessage {
    tokio::time::timeout(DEADLINE, connection.recv())
        .await
        .unwrap()
        .unwrap()
}

async fn send(connection: &CoreConnection, message: CoreMessage) {
    tokio::time::timeout(DEADLINE, connection.sender().send(message))
        .await
        .unwrap()
        .unwrap();
}

async fn expect_call(
    connection: &mut CoreConnection,
    child: ChildHandle,
    expected: HostOperation,
) -> CallId {
    let message = next(connection).await;
    let ProviderMessage::HostCall {
        call,
        child: reported,
        operation,
    } = message
    else {
        panic!("expected host call, got {message:?}");
    };
    assert_eq!(reported, child);
    assert_eq!(operation, expected);
    call
}

async fn reply(connection: &CoreConnection, call: CallId, result: HostResult) {
    send(
        connection,
        CoreMessage::HostResult {
            call,
            result: Ok(result),
        },
    )
    .await;
}

async fn round_trip(
    connection: &mut CoreConnection,
    child: ChildHandle,
    operation: HostOperation,
    result: HostResult,
) {
    let call = expect_call(connection, child, operation).await;
    reply(connection, call, result).await;
}

async fn open_and_begin(connection: &mut CoreConnection, request: &StartChild) {
    let child = request.child.handle;
    send(connection, CoreMessage::StartChild(request.clone())).await;
    for phase in [ChildPhase::Accepted, ChildPhase::Running] {
        assert_eq!(
            next(connection).await,
            ProviderMessage::ChildState {
                child: request.child.clone(),
                phase
            }
        );
    }
    round_trip(
        connection,
        child,
        HostOperation::OpenScope,
        HostResult::Opened {
            session: "child".into(),
        },
    )
    .await;
    round_trip(
        connection,
        child,
        HostOperation::Attach {
            session: "child".into(),
        },
        HostResult::Attached {
            session: "child".into(),
            head_seq: 2,
        },
    )
    .await;
    round_trip(
        connection,
        child,
        HostOperation::Harness(HarnessOperation::StallElapsed),
        HostResult::Harness(HarnessReply::StallElapsed(None)),
    )
    .await;
    round_trip(
        connection,
        child,
        HostOperation::Harness(HarnessOperation::BeginTurn {
            session: "child".into(),
            iterations: 0,
            tools: 0,
        }),
        HostResult::Harness(HarnessReply::Turn(TurnPhase::Model { turn: 1 })),
    )
    .await;
}

async fn close(mut connection: CoreConnection, worker: JoinHandle<std::io::Result<()>>) {
    send(&connection, CoreMessage::Shutdown).await;
    assert_eq!(next(&mut connection).await, ProviderMessage::ShutdownAck);
    connection.close().await.unwrap();
    tokio::time::timeout(DEADLINE, worker)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn worker_sequences_model_tools_and_finalization() {
    let (mut connection, worker, generation) = connect().await;
    let request = request();
    let child = request.child.handle;
    open_and_begin(&mut connection, &request).await;
    round_trip(
        &mut connection,
        child,
        HostOperation::Harness(HarnessOperation::InvokeModel { turn: 1 }),
        HostResult::Harness(HarnessReply::Turn(TurnPhase::Tools { turn: 1 })),
    )
    .await;
    round_trip(
        &mut connection,
        child,
        HostOperation::Harness(HarnessOperation::ExecuteTools { turn: 1 }),
        HostResult::Harness(HarnessReply::Turn(TurnPhase::Done { hit_limit: true })),
    )
    .await;
    round_trip(
        &mut connection,
        child,
        HostOperation::Harness(HarnessOperation::Finalize {
            session: "child".into(),
            reply_boundary: Some(2),
            iterations: 0,
            tools: 0,
            outcome: Ok(aleph_protocol::subagents_provider::HarnessCompletion::Completed),
        }),
        HostResult::Harness(HarnessReply::Finalized {
            text: "answer".into(),
        }),
    )
    .await;
    round_trip(
        &mut connection,
        child,
        HostOperation::CloseScope,
        HostResult::Ack,
    )
    .await;
    let ProviderMessage::ChildTerminal(terminal) = next(&mut connection).await else {
        panic!("missing terminal outcome");
    };
    assert_eq!(terminal.generation, generation);
    assert_eq!(terminal.child, request.child);
    assert_eq!(
        terminal.outcome,
        ChildOutcome::Completed {
            text: "answer".into(),
            turns: 0
        }
    );
    close(connection, worker).await;
}

#[tokio::test]
async fn cancel_remote_model_after_first_delta() {
    let (mut connection, worker, _) = connect().await;
    let request = request();
    let child = request.child.handle;
    open_and_begin(&mut connection, &request).await;
    let call = expect_call(
        &mut connection,
        child,
        HostOperation::Harness(HarnessOperation::InvokeModel { turn: 1 }),
    )
    .await;
    send(
        &connection,
        CoreMessage::HostDelta {
            call,
            delta: ModelDelta::Text("hello".into()),
        },
    )
    .await;
    send(&connection, CoreMessage::CancelChild(child)).await;
    assert_eq!(
        next(&mut connection).await,
        ProviderMessage::CancelHostCall(call)
    );
    send(
        &connection,
        CoreMessage::HostResult {
            call,
            result: Err(ProviderFault::Cancelled),
        },
    )
    .await;
    round_trip(
        &mut connection,
        child,
        HostOperation::Harness(HarnessOperation::Finalize {
            session: "child".into(),
            reply_boundary: Some(2),
            iterations: 0,
            tools: 0,
            outcome: Err(ProviderFault::Cancelled),
        }),
        HostResult::Harness(HarnessReply::Finalized {
            text: String::new(),
        }),
    )
    .await;
    round_trip(
        &mut connection,
        child,
        HostOperation::CloseScope,
        HostResult::Ack,
    )
    .await;
    let ProviderMessage::ChildTerminal(terminal) = next(&mut connection).await else {
        panic!("missing terminal outcome");
    };
    assert_eq!(terminal.outcome, ChildOutcome::Cancelled);
    close(connection, worker).await;
}
