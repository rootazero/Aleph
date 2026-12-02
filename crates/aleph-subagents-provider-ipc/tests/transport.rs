use std::io::ErrorKind;
use std::time::Duration;

use aleph_subagents_provider_ipc::wire::{
    Bootstrap, CallId, ChildHandle, CoreMessage, GenerationId, HostOperation, HostResult,
    ModelDelta, ProviderMessage, SUBAGENTS_PROVIDER_PROTOCOL,
};
use aleph_subagents_provider_ipc::{
    connect_core, connect_provider, read_frame, write_frame, PendingCalls, MAX_MESSAGE_BYTES,
};
use tokio::io::{duplex, split, AsyncWriteExt};

const DEADLINE: Duration = Duration::from_secs(5);

fn generation() -> GenerationId {
    GenerationId {
        core_instance: Default::default(),
        sequence: 1,
    }
}

#[tokio::test]
async fn malformed_or_oversized_frame_settles_pending() {
    let (core, peer) = duplex(64);
    let (core_read, core_write) = split(core);
    let (mut peer_read, mut peer_write) = split(peer);
    let connect = connect_core(core_read, core_write, generation(), DEADLINE);
    let reply = async {
        let Some(CoreMessage::Bootstrap(bootstrap)) = read_frame(&mut peer_read).await.unwrap()
        else {
            panic!("expected bootstrap");
        };
        write_frame(&mut peer_write, &ProviderMessage::Hello(bootstrap))
            .await
            .unwrap();
    };
    let (connection, ()) = tokio::join!(connect, reply);
    let mut connection = connection.unwrap();
    let mut pending = PendingCalls::<HostResult>::default();
    let (_, receiver) = pending.reserve().unwrap();

    // An oversized header terminates without waiting for the advertised payload.
    peer_write.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
    assert!(tokio::time::timeout(DEADLINE, connection.recv())
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        connection.join().await.unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    drop(pending);
    assert!(receiver.await.is_err());
}

#[tokio::test]
async fn incompatible_handshake_cannot_admit() {
    let (core, peer) = duplex(64);
    let (core_read, core_write) = split(core);
    let (mut peer_read, mut peer_write) = split(peer);
    let connect = connect_core(core_read, core_write, generation(), DEADLINE);
    let reply = async {
        assert!(matches!(
            read_frame(&mut peer_read).await.unwrap(),
            Some(CoreMessage::Bootstrap(_))
        ));
        write_frame(
            &mut peer_write,
            &ProviderMessage::Hello(Bootstrap {
                protocol: SUBAGENTS_PROVIDER_PROTOCOL + 1,
                generation: generation(),
            }),
        )
        .await
        .unwrap();
    };
    let (result, ()) = tokio::join!(connect, reply);
    assert!(matches!(result, Err(error) if error.kind() == ErrorKind::InvalidData));
}

#[tokio::test]
async fn nested_callback_does_not_block_stream_and_cancel() {
    tokio::time::timeout(DEADLINE, async {
        let (core, provider) = duplex(256);
        let (core_read, core_write) = split(core);
        let (provider_read, provider_write) = split(provider);
        let (core, provider) = tokio::join!(
            connect_core(core_read, core_write, generation(), DEADLINE),
            connect_provider(provider_read, provider_write, DEADLINE),
        );
        let mut core = core.unwrap();
        let (observed_generation, mut provider) = provider.unwrap();
        assert_eq!(observed_generation, generation());
        let core_tx = core.sender();
        let provider_tx = provider.sender();
        let child = ChildHandle(Default::default());
        let mut pending = PendingCalls::<Result<HostResult, _>>::default();
        let (outer, outer_rx) = pending.reserve().unwrap();
        let (inner, inner_rx) = pending.reserve().unwrap();

        provider_tx
            .send(ProviderMessage::HostCall {
                call: outer,
                child,
                operation: HostOperation::Model {
                    request: serde_json::json!({}),
                },
            })
            .await
            .unwrap();
        assert!(matches!(
            core.recv().await,
            Some(ProviderMessage::HostCall {
                call: CallId(1),
                ..
            })
        ));
        core_tx
            .send(CoreMessage::HostDelta {
                call: outer,
                delta: ModelDelta::Text("first".into()),
            })
            .await
            .unwrap();
        assert!(matches!(
            provider.recv().await,
            Some(CoreMessage::HostDelta {
                call: CallId(1),
                ..
            })
        ));

        provider_tx
            .send(ProviderMessage::HostCall {
                call: inner,
                child,
                operation: HostOperation::OpenScope,
            })
            .await
            .unwrap();
        provider_tx
            .send(ProviderMessage::CancelHostCall(outer))
            .await
            .unwrap();
        assert!(matches!(
            core.recv().await,
            Some(ProviderMessage::HostCall {
                call: CallId(2),
                ..
            })
        ));
        assert_eq!(
            core.recv().await,
            Some(ProviderMessage::CancelHostCall(outer))
        );
        core_tx
            .send(CoreMessage::HostResult {
                call: inner,
                result: Ok(HostResult::Ack),
            })
            .await
            .unwrap();
        core_tx
            .send(CoreMessage::HostResult {
                call: outer,
                result: Err(aleph_subagents_provider_ipc::wire::ProviderFault::Cancelled),
            })
            .await
            .unwrap();
        for _ in 0..2 {
            let Some(CoreMessage::HostResult { call, result }) = provider.recv().await else {
                panic!("expected a host result");
            };
            assert!(pending.settle(call, result));
        }
        assert!(matches!(inner_rx.await.unwrap(), Ok(HostResult::Ack)));
        assert!(outer_rx.await.unwrap().is_err());
        assert!(pending.is_empty());
        assert!(!pending.settle(outer, Ok(HostResult::Ack)));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chunks_round_trip_and_aggregate_is_bounded() {
    let expected = "x".repeat(aleph_protocol::framing::DEFAULT_MAX_PAYLOAD_BYTES as usize);
    let (mut reader, mut writer) = duplex(128 * 1024);
    let (write, read) = tokio::join!(
        write_frame(&mut writer, &expected),
        read_frame::<String>(&mut reader)
    );
    write.unwrap();
    assert_eq!(read.unwrap().unwrap(), expected);
    let excessive = "x".repeat(MAX_MESSAGE_BYTES);
    assert_eq!(
        write_frame(&mut tokio::io::sink(), &excessive)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
}
