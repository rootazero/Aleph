use std::io::{self, Cursor};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use aleph_protocol::framing::DEFAULT_MAX_PAYLOAD_BYTES;
use aleph_protocol::pty::{PtyScreenFrame, PtyScreenPatch};
use aleph_protocol::terminal_provider::{
    Generation, HostFrame, ProviderEvent, ProviderFrame, ProviderOperation, ProviderReply,
    ProviderRequest, RequestId, TERMINAL_PROVIDER_PROTOCOL,
};
use aleph_terminal_provider_ipc::{
    provider_connection, read_frame, request_channel, write_frame, RequestPermit, RequestReceiver,
    RequestSender, MAX_IN_FLIGHT, RELIABLE_CAPACITY,
};
use tokio::io::{AsyncRead, ReadBuf};
use tokio::time::timeout;

struct HeaderOnly(Cursor<[u8; 4]>);

impl AsyncRead for HeaderOnly {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        output: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        assert!(
            self.0.position() < 4,
            "invalid header triggered a body read"
        );
        Pin::new(&mut self.0).poll_read(cx, output)
    }
}

fn physical(body: &[u8]) -> Vec<u8> {
    [(body.len() as u32).to_be_bytes().as_slice(), body].concat()
}

#[tokio::test]
async fn rejects_oversize_before_body_read() {
    for len in [0, DEFAULT_MAX_PAYLOAD_BYTES + 1, u32::MAX] {
        let mut reader = HeaderOnly(Cursor::new(len.to_be_bytes()));
        assert_eq!(
            read_frame::<HostFrame>(&mut reader)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
}

#[tokio::test]
async fn rejects_truncated_frame_and_unknown_variant() {
    assert_eq!(
        read_frame::<HostFrame>(&mut Cursor::new([])).await.unwrap(),
        None
    );
    let encoded = physical(br#"{"message":{"stop":{"generation":1}}}"#);
    for prefix in 1..encoded.len() {
        assert_eq!(
            read_frame::<HostFrame>(&mut Cursor::new(&encoded[..prefix]))
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof,
            "prefix length {prefix}"
        );
    }
    for body in [
        br#"{"message":{"future":{}}}"#.as_slice(),
        br#"{"message":{"stop":{"generation":}}}"#,
        b"{\"message\":\"\xff\"}",
    ] {
        assert_eq!(
            read_frame::<HostFrame>(&mut Cursor::new(physical(body)))
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
}

#[tokio::test]
async fn round_trips_terminal_messages() {
    let host = HostFrame::Hello {
        protocol: TERMINAL_PROVIDER_PROTOCOL,
        generation: Generation(18),
        nonce: [7; 16],
    };
    let provider = ProviderFrame::Hello {
        protocol: TERMINAL_PROVIDER_PROTOCOL,
        generation: Generation(18),
        nonce: [7; 16],
        revision: "test-build".into(),
        operations: vec![ProviderOperation::Spawn],
    };
    let mut host_bytes = Vec::new();
    write_frame(&mut host_bytes, &host).await.unwrap();
    assert_eq!(
        read_frame(&mut Cursor::new(&host_bytes)).await.unwrap(),
        Some(host)
    );
    assert!(read_frame::<ProviderFrame>(&mut Cursor::new(&host_bytes))
        .await
        .is_err());
    let mut provider_bytes = Vec::new();
    write_frame(&mut provider_bytes, &provider).await.unwrap();
    assert_eq!(
        read_frame(&mut Cursor::new(&provider_bytes)).await.unwrap(),
        Some(provider)
    );
    assert!(read_frame::<HostFrame>(&mut Cursor::new(&provider_bytes))
        .await
        .is_err());
}

fn response(id: u64) -> ProviderFrame {
    ProviderFrame::Response {
        generation: Generation(3),
        id: RequestId(id),
        result: Ok(ProviderReply::Input),
    }
}

async fn permit(
    sender: &RequestSender<HostFrame>,
    worker: &mut RequestReceiver<HostFrame>,
    id: u64,
    request: ProviderRequest,
) -> RequestPermit {
    sender
        .reserve()
        .await
        .unwrap()
        .enqueue(HostFrame::Request {
            generation: Generation(3),
            id: RequestId(id),
            request,
        })
        .unwrap();
    worker
        .recv()
        .await
        .unwrap()
        .into_provider_request()
        .unwrap()
        .1
}

async fn input_permit(
    sender: &RequestSender<HostFrame>,
    worker: &mut RequestReceiver<HostFrame>,
    id: u64,
) -> RequestPermit {
    permit(
        sender,
        worker,
        id,
        ProviderRequest::Input {
            session_id: "active".into(),
            data: String::new(),
            base64: false,
        },
    )
    .await
}

fn stopped(id: u64) -> ProviderFrame {
    ProviderFrame::Stopped {
        generation: Generation(id),
    }
}

fn screen(session_id: &str, seq: u64) -> PtyScreenFrame {
    PtyScreenFrame {
        session_id: session_id.into(),
        seq,
        rows: 24,
        cols: 80,
        patch: PtyScreenPatch::default(),
    }
}

#[tokio::test]
async fn control_transmission_survives_screen_pressure() {
    let (requests, mut worker, sender, mut writer) = provider_connection();
    let exited = sender.session(Generation(3), "gone".into()).unwrap();
    let active = sender.session(Generation(3), "active".into()).unwrap();
    for seq in 1..=1_000 {
        exited
            .publish_screen(|| Some(screen("gone", seq)))
            .await
            .unwrap();
        active
            .publish_screen(|| Some(screen("active", seq)))
            .await
            .unwrap();
    }
    let held: Vec<_> = (1..MAX_IN_FLIGHT)
        .map(|_| requests.try_reserve().unwrap())
        .collect();
    sender
        .reserve_response(input_permit(&requests, &mut worker, 0).await)
        .await
        .unwrap()
        .send_response(Ok(ProviderReply::Input))
        .unwrap();
    for id in 1..(RELIABLE_CAPACITY - 1) as u64 {
        sender.send_stopped(Generation(id)).await.unwrap();
    }
    exited
        .send_exit(Some(4), || "last output".into())
        .await
        .unwrap();
    assert!(exited
        .publish_screen(|| Some(screen("gone", 1_001)))
        .await
        .is_err());

    let (mut sink, mut source) = tokio::io::duplex(1);
    let extra = sender.send_stopped(Generation(50));
    let mut wire = Vec::new();
    {
        let blocked_write = writer.write_next(&mut sink);
        tokio::pin!(blocked_write);
        assert!(timeout(Duration::ZERO, &mut blocked_write).await.is_err());
        tokio::pin!(extra);
        assert!(timeout(Duration::ZERO, &mut extra).await.is_err());
        assert_eq!(
            requests.try_reserve().err().unwrap().kind(),
            io::ErrorKind::WouldBlock
        );
        let (sent, received) = tokio::join!(&mut blocked_write, read_frame(&mut source));
        assert!(sent.unwrap());
        assert_eq!(received.unwrap(), Some(response(0)));
        extra.await.unwrap();
        assert!(requests.try_reserve().is_ok());
        drop(held);
    }
    for _ in 1..(RELIABLE_CAPACITY + 2) {
        assert!(writer.write_next(&mut wire).await.unwrap());
    }
    // Decode in wire order so the observed exit can be compared with following screens.
    let mut wire = Cursor::new(wire);
    for id in 1..(RELIABLE_CAPACITY - 1) as u64 {
        assert_eq!(read_frame(&mut wire).await.unwrap(), Some(stopped(id)));
    }
    assert_eq!(
        read_frame(&mut wire).await.unwrap(),
        Some(ProviderFrame::Event {
            generation: Generation(3),
            session_id: "gone".into(),
            event: ProviderEvent::Exit {
                exit_code: Some(4),
                screen: "last output".into()
            },
        })
    );
    assert_eq!(read_frame(&mut wire).await.unwrap(), Some(stopped(50)));
    assert_eq!(
        read_frame(&mut wire).await.unwrap(),
        Some(ProviderFrame::Event {
            generation: Generation(3),
            session_id: "active".into(),
            event: ProviderEvent::Screen(screen("active", 1_000)),
        })
    );
    drop((sender, exited, active));
    assert!(!writer.write_next(&mut Vec::new()).await.unwrap());
}

#[tokio::test]
async fn selected_screen_finishes_before_exit_and_queued_screen_is_discarded() {
    let (_, _, sender, mut writer) = provider_connection();
    let session = sender.session(Generation(3), "gone".into()).unwrap();
    let producer = sender.session(Generation(3), "gone".into()).unwrap();
    let (mut sink, mut source) = tokio::io::duplex(1);

    // Start a waiting writer before publishing to exercise the producer wake path.
    {
        let writing = writer.write_next(&mut sink);
        tokio::pin!(writing);
        assert!(timeout(Duration::ZERO, &mut writing).await.is_err());
        session
            .publish_screen(|| Some(screen("gone", 1)))
            .await
            .unwrap();
        assert!(timeout(Duration::ZERO, &mut writing).await.is_err());
        producer
            .publish_screen(|| Some(screen("gone", 2)))
            .await
            .unwrap();
        session.send_exit(None, String::new).await.unwrap();
        assert!(producer
            .publish_screen(|| Some(screen("gone", 3)))
            .await
            .is_err());

        let (sent, received) = tokio::join!(&mut writing, read_frame(&mut source));
        assert!(sent.unwrap());
        assert_eq!(
            received.unwrap(),
            Some(ProviderFrame::Event {
                generation: Generation(3),
                session_id: "gone".into(),
                event: ProviderEvent::Screen(screen("gone", 1)),
            })
        );
    }
    drop((sender, session, producer));
    let mut wire = Vec::new();
    assert!(writer.write_next(&mut wire).await.unwrap());
    assert!(!writer.write_next(&mut wire).await.unwrap());
    let mut reader = Cursor::new(wire);
    assert_eq!(
        read_frame(&mut reader).await.unwrap(),
        Some(ProviderFrame::Event {
            generation: Generation(3),
            session_id: "gone".into(),
            event: ProviderEvent::Exit {
                exit_code: None,
                screen: String::new()
            },
        })
    );
    assert_eq!(
        read_frame::<ProviderFrame>(&mut reader).await.unwrap(),
        None
    );
}

#[tokio::test]
async fn dropping_output_receiver_releases_queued_request_credit_and_wakes_reliable_sender() {
    let (requests, mut worker, sender, writer) = provider_connection();
    let held: Vec<_> = (1..MAX_IN_FLIGHT)
        .map(|_| requests.try_reserve().unwrap())
        .collect();
    sender
        .reserve_response(input_permit(&requests, &mut worker, 0).await)
        .await
        .unwrap()
        .send_response(Ok(ProviderReply::Input))
        .unwrap();
    assert_eq!(
        requests.try_reserve().err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    for id in 1..RELIABLE_CAPACITY as u64 {
        sender.send_stopped(Generation(id)).await.unwrap();
    }
    let pending = sender.send_stopped(Generation(50));
    tokio::pin!(pending);
    assert!(timeout(Duration::ZERO, &mut pending).await.is_err());
    drop(writer);
    assert_eq!(pending.await.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    assert!(requests.try_reserve().is_ok());
    drop(held);
}

#[tokio::test]
async fn admission_covers_reservation_queue_and_settlement() {
    let (sender, mut worker) = request_channel();
    let cancelled = sender.reserve().await.unwrap();
    drop(cancelled);
    for id in 0..MAX_IN_FLIGHT {
        sender.try_reserve().unwrap().enqueue(id).unwrap();
    }
    let (first, admission) = worker.recv().await.unwrap().into_parts();
    assert_eq!(first, 0);
    assert_eq!(
        sender.try_reserve().err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    let blocked = sender.reserve();
    tokio::pin!(blocked);
    assert!(timeout(Duration::ZERO, &mut blocked).await.is_err());
    drop(admission);
    let after_settlement = blocked.await.unwrap();
    let blocked = sender.reserve();
    tokio::pin!(blocked);
    assert!(timeout(Duration::ZERO, &mut blocked).await.is_err());
    drop(worker);
    assert_eq!(
        blocked.await.err().unwrap().kind(),
        io::ErrorKind::BrokenPipe
    );
    assert_eq!(
        after_settlement.enqueue(42).unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
}

#[tokio::test]
async fn mismatched_reply_and_invalid_control_are_rejected_without_queueing() {
    let (requests, mut worker, sender, mut writer) = provider_connection();
    let reservation = sender
        .reserve_response(input_permit(&requests, &mut worker, 17).await)
        .await
        .unwrap();
    assert_eq!(
        reservation
            .send_response(Ok(ProviderReply::Resize))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    let held: Vec<_> = (0..MAX_IN_FLIGHT)
        .map(|_| requests.try_reserve().unwrap())
        .collect();
    assert_eq!(
        sender
            .send_hello(1, Generation(3), [0; 16], &"x".repeat(4097), &[])
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    let session = sender.session(Generation(3), "active".into()).unwrap();
    assert_eq!(
        session
            .publish_screen(|| Some(screen("other", 1)))
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    drop((session, held, sender));
    assert!(!writer.write_next(&mut Vec::new()).await.unwrap());
}

#[tokio::test]
async fn cancel_or_close_response_reservations_release_all_permits() {
    let (requests, mut worker, sender, writer) = provider_connection();
    let snapshot = || ProviderRequest::Snapshot {
        session_id: "active".into(),
    };
    let capture = sender
        .reserve_response(permit(&requests, &mut worker, 17, snapshot()).await)
        .await
        .unwrap();
    {
        let waiting = sender.reserve_response(permit(&requests, &mut worker, 18, snapshot()).await);
        tokio::pin!(waiting);
        assert!(timeout(Duration::ZERO, &mut waiting).await.is_err());
    }
    let held: Vec<_> = (2..MAX_IN_FLIGHT)
        .map(|_| requests.try_reserve().unwrap())
        .collect();
    let waiting = sender.reserve_response(permit(&requests, &mut worker, 19, snapshot()).await);
    tokio::pin!(waiting);
    assert!(timeout(Duration::ZERO, &mut waiting).await.is_err());
    drop(writer);
    assert_eq!(
        waiting.await.err().unwrap().kind(),
        io::ErrorKind::BrokenPipe
    );
    assert_eq!(
        capture
            .send_response(Err(
                aleph_protocol::terminal_provider::ProviderFailure::NativeFailure {
                    message: "closing".into(),
                }
            ))
            .unwrap_err()
            .kind(),
        io::ErrorKind::BrokenPipe
    );
    assert!(requests.try_reserve().is_ok());
    drop(held);
}

#[tokio::test]
async fn foreign_permit_cannot_use_another_connections_output_even_with_matching_ids() {
    let (requests, mut worker, output, mut writer) = provider_connection();
    let (foreign_requests, mut foreign_worker, foreign_output, _) = provider_connection();
    let local = input_permit(&requests, &mut worker, 7).await;
    let foreign = input_permit(&foreign_requests, &mut foreign_worker, 7).await;
    let error = output.reserve_response(foreign).await.err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert!(error.to_string().contains("another connection"));
    assert_eq!(
        (0..MAX_IN_FLIGHT)
            .map(|_| foreign_requests.try_reserve().unwrap())
            .collect::<Vec<_>>()
            .len(),
        MAX_IN_FLIGHT
    );

    output
        .reserve_response(local)
        .await
        .unwrap()
        .send_response(Ok(ProviderReply::Input))
        .unwrap();
    drop((output, foreign_output));
    let mut wire = Vec::new();
    assert!(writer.write_next(&mut wire).await.unwrap());
    assert!(!writer.write_next(&mut wire).await.unwrap());
    assert_eq!(
        read_frame(&mut Cursor::new(wire)).await.unwrap(),
        Some(response(7))
    );
}

#[tokio::test]
async fn public_history_cursor_with_leading_zeros_survives_private_wire() {
    use aleph_protocol::pty::{PtyHistoryError, PtyHistoryRequest};
    use aleph_protocol::terminal_provider::TerminalHistory;

    let before = format!("{}{}", "0".repeat(4097), u64::MAX);
    let public = serde_json::json!({"session_id":"active","before":before,"limit":64});
    let request: PtyHistoryRequest = serde_json::from_value(public.clone()).unwrap();
    assert_eq!(request.validate(), Ok(Some(u64::MAX)));
    assert_eq!(serde_json::to_value(&request).unwrap(), public);
    let history = TerminalHistory::try_from(request).unwrap();
    let mut wire = Vec::new();
    write_frame(
        &mut wire,
        &HostFrame::Request {
            generation: Generation(3),
            id: RequestId(4),
            request: ProviderRequest::History(history),
        },
    )
    .await
    .unwrap();
    assert!(wire.len() < 256);
    let Some(HostFrame::Request {
        request: ProviderRequest::History(history),
        ..
    }) = read_frame(&mut Cursor::new(wire)).await.unwrap()
    else {
        panic!("expected history request");
    };
    let forwarded = PtyHistoryRequest::from(history);
    assert_eq!(forwarded.before.as_deref(), Some("18446744073709551615"));
    assert_eq!(forwarded.validate(), Ok(Some(u64::MAX)));
    assert_eq!(forwarded.limit, 64);
    let invalid = PtyHistoryRequest {
        before: Some("18446744073709551616".into()),
        ..forwarded
    };
    assert_eq!(
        TerminalHistory::try_from(invalid),
        Err(PtyHistoryError::InvalidCursor)
    );
}

#[tokio::test]
async fn private_long_fields_round_trip_across_utf8_boundaries() {
    use aleph_protocol::capability::{PtySpawnParams, MAX_PTY_INPUT_BYTES};
    use aleph_protocol::terminal_provider::TerminalSpawn;

    let text = format!("{}{}", "a".repeat(4095), "𐐀".repeat(8192));
    let mut input = text.clone();
    input.extend(std::iter::repeat_n('z', MAX_PTY_INPUT_BYTES - input.len()));
    for request in [
        ProviderRequest::Input {
            session_id: "active".into(),
            data: input,
            base64: false,
        },
        ProviderRequest::Spawn(TerminalSpawn {
            session_id: "new".into(),
            params: PtySpawnParams {
                command: Some(text.clone()),
                args: vec![text.clone(), String::new()],
                cwd: Some(text.clone()),
                env: [
                    (text.clone(), text.clone()),
                    ("empty".into(), String::new()),
                ]
                .into(),
                ..Default::default()
            },
            scrollback_lines: 1000,
        }),
    ] {
        let frame = HostFrame::Request {
            generation: Generation(3),
            id: RequestId(5),
            request,
        };
        let mut wire = Vec::new();
        write_frame(&mut wire, &frame).await.unwrap();
        assert_eq!(
            read_frame(&mut Cursor::new(wire)).await.unwrap(),
            Some(frame)
        );
    }

    let body = format!(r#"{{"chunked":{}}}"#, "9".repeat(129));
    let error = read_frame::<ProviderFrame>(&mut Cursor::new(physical(body.as_bytes())))
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "terminal provider JSON number token exceeds encoded limit"
    );
}
