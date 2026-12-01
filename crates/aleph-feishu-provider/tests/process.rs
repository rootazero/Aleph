use aleph_feishu_provider_ipc::{
    config::{FeishuActivation, FeishuConfigShape, Region, TransportShape},
    read_frame, write_frame, BindingId, Compatibility, CoreRequest, Duplex, Effect, Frame,
    FrameBody, ProviderReply, RequestId, Role, StreamId, FRAME_LIMIT, HANDSHAKE_LIMIT,
};
use std::{future::Future, net::TcpListener, process::Stdio, time::Duration};
use tokio::{
    io::AsyncWriteExt,
    process::{ChildStdin, ChildStdout, Command},
    time::{timeout, Instant},
};

mod transport;

const LIMIT: Duration = Duration::from_secs(10);

/// Keep process ownership outside the assertion task. A panic or timeout
/// closes the fixture's pipes, and the owner still kills and waits if needed.
async fn fixture<F>(scenario: impl FnOnce(ChildStdin, ChildStdout) -> F, success: bool)
where
    F: Future<Output = ()> + Send + 'static,
{
    fixture_at(None, scenario, success).await;
}

async fn fixture_at<F>(
    platform: Option<std::net::SocketAddr>,
    scenario: impl FnOnce(ChildStdin, ChildStdout) -> F,
    success: bool,
) where
    F: Future<Output = ()> + Send + 'static,
{
    let mut command = Command::new(env!("CARGO_BIN_EXE_aleph-feishu-provider"));
    command
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    if let Some(system_root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", system_root);
    }
    if let Some(platform) = platform {
        command.env("ALEPH_FEISHU_TEST_ENDPOINT", platform.to_string());
    }
    let mut child = command.spawn().unwrap();
    let mut assertion = tokio::spawn(scenario(
        child.stdin.take().unwrap(),
        child.stdout.take().unwrap(),
    ));
    let result = timeout(LIMIT, &mut assertion).await;
    if result.is_err() {
        assertion.abort();
        let _ = assertion.await;
    }
    let natural_exit = timeout(LIMIT, child.wait()).await;
    let status = match natural_exit {
        Ok(Ok(status)) => Some(status),
        _ => {
            let _ = child.start_kill();
            timeout(LIMIT, child.wait())
                .await
                .expect("fixture reap timed out")
                .expect("fixture wait failed");
            None
        }
    };
    result
        .expect("fixture scenario timed out")
        .expect("fixture scenario failed");
    assert_eq!(
        status
            .expect("companion failed to exit without escalation")
            .success(),
        success
    );
}

fn shape(transport: TransportShape) -> FeishuConfigShape {
    FeishuConfigShape {
        region: Region::Lark,
        transport,
    }
}

fn preflight(binding: BindingId, transport: TransportShape) -> Frame {
    Frame {
        binding,
        generation: None,
        id: RequestId(1),
        body: FrameBody::CoreRequest(CoreRequest::Preflight {
            compatibility: Compatibility::local(),
            shape: shape(transport),
        }),
    }
}

async fn handshake(
    writer: &mut ChildStdin,
    reader: &mut ChildStdout,
    binding: BindingId,
    transport: TransportShape,
) {
    write_frame(writer, &preflight(binding, transport), HANDSHAKE_LIMIT)
        .await
        .unwrap();
    let reply = read_frame(reader, HANDSHAKE_LIMIT).await.unwrap();
    assert_eq!(
        (reply.binding, reply.generation, reply.id),
        (binding, None, RequestId(1))
    );
    assert!(
        matches!(reply.body, FrameBody::ProviderReply(ProviderReply::Preflight(tuple)) if tuple == Compatibility::local())
    );
}

fn activation(binding: BindingId, generation: u64) -> Frame {
    Frame {
        binding,
        generation: Some(generation),
        id: RequestId(2),
        body: FrameBody::CoreRequest(CoreRequest::Activate(FeishuActivation {
            app_id: "fixture-app".into(),
            app_secret: "fixture-secret".into(),
            verification_token: Some("fixture-token".into()),
            encrypt_key: Some("fixture-key".into()),
            inbound: Default::default(),
            staging_root: None,
            render_mode: Default::default(),
            streaming: true,
            typing_indicator: true,
        })),
    }
}

#[tokio::test]
async fn actual_child_preflights_with_callback_occupied_and_stops_before_activation() {
    let occupied = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = occupied.local_addr().unwrap();
    fixture(
        move |mut writer, mut reader| async move {
            let _keep_occupied = occupied;
            let binding = BindingId::fresh();
            handshake(
                &mut writer,
                &mut reader,
                binding,
                TransportShape::Webhook {
                    host: address.ip().to_string(),
                    port: address.port(),
                    path: "/fixture".into(),
                },
            )
            .await;
            write_frame(
                &mut writer,
                &Frame {
                    binding,
                    generation: None,
                    id: RequestId(2),
                    body: FrameBody::CoreRequest(CoreRequest::Stop),
                },
                HANDSHAKE_LIMIT,
            )
            .await
            .unwrap();
            let reply = read_frame(&mut reader, HANDSHAKE_LIMIT).await.unwrap();
            assert_eq!(
                (reply.binding, reply.generation, reply.id),
                (binding, None, RequestId(2))
            );
            assert!(matches!(
                reply.body,
                FrameBody::ProviderReply(ProviderReply::Stopped)
            ));
        },
        true,
    )
    .await;
}

#[tokio::test]
async fn actual_child_echoes_the_host_generation_and_stops_after_activation() {
    let platform = transport::Platform::start().await;
    let callback = transport::free_callback();
    fixture_at(
        Some(platform.address),
        move |mut writer, mut reader| async move {
            let binding = BindingId::fresh();
            let generation = 23;
            handshake(
                &mut writer,
                &mut reader,
                binding,
                transport::webhook_shape(callback),
            )
            .await;
            write_frame(
                &mut writer,
                &activation(binding, generation),
                HANDSHAKE_LIMIT,
            )
            .await
            .unwrap();
            let reply = read_frame(&mut reader, HANDSHAKE_LIMIT).await.unwrap();
            assert_eq!(
                (reply.binding, reply.generation, reply.id),
                (binding, Some(generation), RequestId(2))
            );
            assert!(matches!(
                reply.body,
                FrameBody::ProviderReply(ProviderReply::Activated)
            ));
            let (connection, _incoming) =
                Duplex::start(reader, writer, Role::Core, binding, generation);
            let reply = connection
                .call(
                    FrameBody::CoreRequest(CoreRequest::Snapshot {
                        stream: StreamId("fixture-stream".into()),
                        text: "generated".into(),
                    }),
                    Instant::now() + LIMIT,
                )
                .await;
            assert!(matches!(
                reply,
                Ok(FrameBody::ProviderReply(ProviderReply::Snapshot(
                    Effect::DefinitelyUnsent
                )))
            ));
            let mut health = connection.health();
            health
                .wait_for(|health| *health == Some(aleph_feishu_provider_ipc::Health::Ready))
                .await
                .unwrap();
            assert!(matches!(
                connection
                    .call(
                        FrameBody::CoreRequest(CoreRequest::Stop),
                        Instant::now() + LIMIT
                    )
                    .await,
                Ok(FrameBody::ProviderReply(ProviderReply::Stopped))
            ));
        },
        true,
    )
    .await;
}

#[tokio::test]
async fn actual_child_rejects_wrong_target_and_oversized_handshake() {
    fixture(
        |mut writer, mut reader| async move {
            let mut frame = preflight(BindingId::fresh(), TransportShape::WebSocket);
            let FrameBody::CoreRequest(CoreRequest::Preflight { compatibility, .. }) =
                &mut frame.body
            else {
                unreachable!()
            };
            compatibility.arch = "wrong-fixture-architecture".into();
            write_frame(&mut writer, &frame, HANDSHAKE_LIMIT)
                .await
                .unwrap();
            assert_eq!(
                read_frame(&mut reader, HANDSHAKE_LIMIT)
                    .await
                    .err()
                    .unwrap()
                    .kind(),
                std::io::ErrorKind::UnexpectedEof
            );
        },
        false,
    )
    .await;
    fixture(
        |mut writer, mut reader| async move {
            writer.write_u32((FRAME_LIMIT + 1) as u32).await.unwrap();
            writer.flush().await.unwrap();
            assert_eq!(
                read_frame(&mut reader, HANDSHAKE_LIMIT)
                    .await
                    .err()
                    .unwrap()
                    .kind(),
                std::io::ErrorKind::UnexpectedEof
            );
        },
        false,
    )
    .await;
}

#[tokio::test]
async fn actual_child_rejects_activation_from_another_connection() {
    fixture(
        |mut writer, mut reader| async move {
            handshake(
                &mut writer,
                &mut reader,
                BindingId::fresh(),
                TransportShape::WebSocket,
            )
            .await;
            write_frame(
                &mut writer,
                &activation(BindingId::fresh(), 23),
                HANDSHAKE_LIMIT,
            )
            .await
            .unwrap();
            assert_eq!(
                read_frame(&mut reader, HANDSHAKE_LIMIT)
                    .await
                    .err()
                    .unwrap()
                    .kind(),
                std::io::ErrorKind::UnexpectedEof
            );
        },
        false,
    )
    .await;
}
