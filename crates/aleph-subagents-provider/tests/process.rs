use std::process::Stdio;
use std::time::Duration;

use aleph_protocol::subagents_provider::{CoreMessage, GenerationId, ProviderMessage};
use aleph_subagents_provider_ipc::connect_core;
use tokio::process::Command;
use uuid::Uuid;

#[tokio::test]
async fn companion_acknowledges_shutdown_and_exits_after_stdin_closes() {
    let deadline = Duration::from_secs(5);
    let mut process = Command::new(env!("CARGO_BIN_EXE_aleph-subagents-provider"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let generation = GenerationId {
        core_instance: Uuid::from_u128(9),
        sequence: 1,
    };
    let mut connection = connect_core(
        process.stdout.take().unwrap(),
        process.stdin.take().unwrap(),
        generation,
        deadline,
    )
    .await
    .unwrap();
    tokio::time::timeout(deadline, async {
        connection
            .sender()
            .send(CoreMessage::Shutdown)
            .await
            .unwrap();
        assert_eq!(connection.recv().await, Some(ProviderMessage::ShutdownAck));
        connection.close().await.unwrap();
        assert!(process.wait().await.unwrap().success());
    })
    .await
    .expect("companion must finish after its supervisor closes stdin");
}
