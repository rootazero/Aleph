use std::io::{self, Cursor};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use aleph_protocol::framing::DEFAULT_MAX_PAYLOAD_BYTES;
use aleph_protocol::pty::{PtyScreenFrame, PtyScreenPatch};
use aleph_protocol::terminal_provider::{
    Generation, HostFrame, ProviderEvent, ProviderFrame, ProviderOperation, ProviderReply,
    RequestId, TERMINAL_PROVIDER_PROTOCOL,
};
use aleph_terminal_provider_ipc::{
    provider_output, read_frame, request_channel, write_frame, MAX_IN_FLIGHT, RELIABLE_CAPACITY,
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
    let encoded = physical(br#"{"message":{"kind":"stop","generation":1}}"#);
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
        br#"{"message":{"kind":"future"}}"#.as_slice(),
        br#"{"message":{"kind":"stop","generation":}}"#,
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
    let (sender, mut writer) = provider_output();
    let exited = sender.session(Generation(3), "gone".into());
    let active = sender.session(Generation(3), "active".into());
    for seq in 1..=1_000 {
        exited.publish_screen(screen("gone", seq)).unwrap();
        active.publish_screen(screen("active", seq)).unwrap();
    }
    let (requests, mut worker) = request_channel();
    let held: Vec<_> = (1..MAX_IN_FLIGHT)
        .map(|_| requests.try_reserve().unwrap())
        .collect();
    requests.reserve().await.unwrap().enqueue(()).unwrap();
    sender
        .send_response(
            Generation(3),
            RequestId(0),
            Ok(ProviderReply::Input),
            worker.recv().await.unwrap().admission,
        )
        .await
        .unwrap();
    for id in 1..(RELIABLE_CAPACITY - 1) as u64 {
        sender.send_reliable(response(id)).await.unwrap();
    }
    exited
        .send_exit(Some(4), "last output".into())
        .await
        .unwrap();
    assert!(exited.publish_screen(screen("gone", 1_001)).is_err());

    let (mut sink, mut source) = tokio::io::duplex(1);
    let extra = sender.send_reliable(response(50));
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
        assert_eq!(read_frame(&mut wire).await.unwrap(), Some(response(id)));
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
    assert_eq!(read_frame(&mut wire).await.unwrap(), Some(response(50)));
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
    let (sender, mut writer) = provider_output();
    let session = sender.session(Generation(3), "gone".into());
    let producer = sender.session(Generation(3), "gone".into());
    let (mut sink, mut source) = tokio::io::duplex(1);

    // Start a waiting writer before publishing to exercise the producer wake path.
    {
        let writing = writer.write_next(&mut sink);
        tokio::pin!(writing);
        assert!(timeout(Duration::ZERO, &mut writing).await.is_err());
        session.publish_screen(screen("gone", 1)).unwrap();
        assert!(timeout(Duration::ZERO, &mut writing).await.is_err());
        producer.publish_screen(screen("gone", 2)).unwrap();
        session.send_exit(None, String::new()).await.unwrap();
        assert!(producer.publish_screen(screen("gone", 3)).is_err());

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
    let (sender, writer) = provider_output();
    let (requests, mut worker) = request_channel();
    let held: Vec<_> = (1..MAX_IN_FLIGHT)
        .map(|_| requests.try_reserve().unwrap())
        .collect();
    requests.reserve().await.unwrap().enqueue(()).unwrap();
    let admitted = worker.recv().await.unwrap();
    sender
        .send_response(
            Generation(3),
            RequestId(0),
            Ok(ProviderReply::Input),
            admitted.admission,
        )
        .await
        .unwrap();
    assert_eq!(
        requests.try_reserve().err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    for id in 1..RELIABLE_CAPACITY as u64 {
        sender.send_reliable(response(id)).await.unwrap();
    }
    let pending = sender.send_reliable(response(50));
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
    let first = worker.recv().await.unwrap();
    assert_eq!(first.request, 0);
    assert_eq!(
        sender.try_reserve().err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    let blocked = sender.reserve();
    tokio::pin!(blocked);
    assert!(timeout(Duration::ZERO, &mut blocked).await.is_err());
    drop(first);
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
