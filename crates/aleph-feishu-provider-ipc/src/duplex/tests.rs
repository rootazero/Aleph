use super::*;
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::{duplex, split, ReadBuf};

const GENERATION: u64 = 71;
const TEST_TIMEOUT: Duration = Duration::from_secs(2);

fn deadline() -> Instant {
    Instant::now() + TEST_TIMEOUT
}

fn endpoints() -> ((Arc<Duplex>, Incoming), (Arc<Duplex>, Incoming)) {
    let (left, right) = duplex(FRAME_LIMIT);
    let (lr, lw) = split(left);
    let (rr, rw) = split(right);
    let binding = BindingId::fresh();
    let (core, core_in) = Duplex::start(lr, lw, Role::Core, binding, GENERATION);
    let (provider, provider_in) = Duplex::start(rr, rw, Role::Provider, binding, GENERATION);
    ((Arc::new(core), core_in), (Arc::new(provider), provider_in))
}

fn snapshot(stream: usize) -> FrameBody {
    FrameBody::CoreRequest(CoreRequest::Snapshot {
        stream: StreamId(stream.to_string()),
        text: "generated".into(),
    })
}

fn ingress() -> FrameBody {
    let message = serde_json::from_value(serde_json::json!({
        "id": "message", "channel_id": "feishu:fixture", "conversation_id": "conversation",
        "sender_id": "sender", "text": "generated", "timestamp": "2026-01-01T00:00:00Z",
        "attachments": [], "is_group": false
    }))
    .unwrap();
    FrameBody::ProviderRequest(ProviderRequest::AdmitInbound(message))
}

fn confirmed(message: &str) -> FrameBody {
    FrameBody::ProviderReply(ProviderReply::Snapshot(Effect::Confirmed {
        message_id: Some(message.into()),
    }))
}

async fn recv(incoming: &mut Incoming) -> (Frame, Responder) {
    timeout_at(deadline(), incoming.recv())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn wrong_binding_and_oversize_are_rejected() {
    for (binding, generation) in [
        (Some(BindingId::fresh()), GENERATION),
        (None, GENERATION - 1),
    ] {
        let (left, mut right) = duplex(FRAME_LIMIT);
        let (lr, lw) = split(left);
        let expected = BindingId::fresh();
        let (core, mut incoming) = Duplex::start(lr, lw, Role::Core, expected, GENERATION);
        write_frame(
            &mut right,
            &Frame {
                binding: binding.unwrap_or(expected),
                generation: Some(generation),
                id: RequestId(3),
                body: ingress(),
            },
            FRAME_LIMIT,
        )
        .await
        .unwrap();
        timeout_at(deadline(), core.closed()).await.unwrap();
        // Check the channel directly as recv() prioritizes closure.
        assert!(incoming.application.try_recv().is_err());
        assert!(incoming.control.try_recv().is_err());
    }

    struct PrefixOnly(Option<[u8; 4]>);
    impl AsyncRead for PrefixOnly {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            assert_eq!(
                buf.remaining(),
                4,
                "decoder allocated or requested a body buffer"
            );
            buf.put_slice(
                &self
                    .0
                    .take()
                    .expect("decoder tried to read oversized payload"),
            );
            Poll::Ready(Ok(()))
        }
    }
    for (length, limit) in [
        (u32::MAX, FRAME_LIMIT),
        (HANDSHAKE_LIMIT as u32 + 1, HANDSHAKE_LIMIT),
    ] {
        let result = read_frame(&mut PrefixOnly(Some(length.to_be_bytes())), limit).await;
        assert!(matches!(result, Err(ref error) if error.kind() == io::ErrorKind::InvalidData));
    }
}

#[tokio::test]
async fn shutdown_progresses_when_application_slots_are_full() {
    let ((core, _), (_provider, mut provider_in)) = endpoints();
    let mut calls = Vec::new();
    let mut held_responses = Vec::new();
    for stream in 0..APPLICATION_SLOTS {
        let core = core.clone();
        calls.push(tokio::spawn(async move {
            core.call(snapshot(stream), deadline()).await
        }));
        let (_, reply) = recv(&mut provider_in).await;
        held_responses.push(reply);
    }
    assert!(matches!(
        core.call(snapshot(99), deadline()).await,
        Err(CallError::Unwritten)
    ));
    let stopper = core.clone();
    let stop = tokio::spawn(async move {
        stopper
            .call(FrameBody::CoreRequest(CoreRequest::Stop), deadline())
            .await
    });
    let (frame, reply) = recv(&mut provider_in).await;
    assert!(matches!(
        frame.body,
        FrameBody::CoreRequest(CoreRequest::Stop)
    ));
    reply
        .reply_and_flush(FrameBody::ProviderReply(ProviderReply::Stopped), deadline())
        .await
        .unwrap();
    assert!(matches!(
        stop.await.unwrap(),
        Ok(FrameBody::ProviderReply(ProviderReply::Stopped))
    ));
    core.close();
    for call in calls {
        assert!(matches!(
            call.await.unwrap(),
            Err(CallError::PossiblyWritten)
        ));
    }
}

struct PartialWriter(Option<oneshot::Sender<()>>);
impl AsyncWrite for PartialWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Some(first_byte) = self.0.take() {
            let _ = first_byte.send(());
            Poll::Ready(Ok(1))
        } else {
            Poll::Pending
        }
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

struct TestWriteAdmission(Mutex<bool>);

impl WriteAdmission for TestWriteAdmission {
    fn submit(&self, write: Box<dyn FnOnce() + '_>) {
        if *self.0.lock().unwrap() {
            write();
        }
    }
}

fn send_request(text: &str) -> FeishuSend {
    FeishuSend {
        message: aleph_slot_api::channel::OutboundMessage::text("chat", text),
        attachment: None,
    }
}

#[tokio::test]
async fn queued_shell_send_rechecks_admission_after_the_writer_unblocks() {
    let (reader, _reader_peer) = duplex(128);
    let (writer, mut writer_peer) = duplex(1);
    let (core, _incoming) =
        Duplex::start(reader, writer, Role::Core, BindingId::fresh(), GENERATION);
    let first = core.call(snapshot(0), deadline());
    let mut first = std::pin::pin!(first);
    assert!(std::future::poll_fn(|cx| Poll::Ready(first.as_mut().poll(cx).is_pending())).await);
    // Reading one byte proves the first frame occupies the writer while the
    // second is queued. Its tail cannot fit into the one-byte pipe.
    use tokio::io::AsyncReadExt;
    let first_byte = writer_peer.read_u8().await.unwrap();
    let admission = Arc::new(TestWriteAdmission(Mutex::new(true)));
    let guarded = core.call_guarded_send(send_request("stale"), deadline(), admission.clone());
    let mut guarded = std::pin::pin!(guarded);
    assert!(std::future::poll_fn(|cx| Poll::Ready(guarded.as_mut().poll(cx).is_pending())).await);
    let FrameBody::CoreRequest(update) = snapshot(1) else {
        unreachable!()
    };
    let mut stream = Box::pin(core.call_guarded_reply(update, deadline(), admission.clone()));
    assert!(std::future::poll_fn(|cx| Poll::Ready(stream.as_mut().poll(cx).is_pending())).await);
    let mut cancelled = Box::pin(core.call_guarded_send(
        send_request("cancelled"),
        deadline(),
        Arc::new(TestWriteAdmission(Mutex::new(true))),
    ));
    assert!(std::future::poll_fn(|cx| Poll::Ready(cancelled.as_mut().poll(cx).is_pending())).await);
    drop(cancelled);
    *admission.0.try_lock().unwrap() = false;
    let mut first_frame = std::io::Cursor::new([first_byte]).chain(&mut writer_peer);
    assert!(matches!(
        read_frame(&mut first_frame, FRAME_LIMIT)
            .await
            .unwrap()
            .body,
        FrameBody::CoreRequest(CoreRequest::Snapshot { .. })
    ));
    assert!(matches!(guarded.await, Err(CallError::Unwritten)));
    tokio::select! {
        result = &mut stream => assert!(matches!(result, Err(CallError::Unwritten))),
        byte = writer_peer.read_u8() => panic!("stale snapshot reached the writer: {byte:?}"),
    }

    *admission.0.lock().unwrap() = true;
    let live = core.call_guarded_send(send_request("live"), deadline(), admission);
    let mut live = std::pin::pin!(live);
    let frame = tokio::select! {
        _ = &mut live => panic!("call returned before write"),
        frame = read_frame(&mut writer_peer, FRAME_LIMIT) => frame.unwrap(),
    };
    match frame.body {
        FrameBody::CoreRequest(CoreRequest::Send(send)) => assert_eq!(send.message.text, "live"),
        _ => panic!("expected live outbound send"),
    }
}

#[tokio::test]
async fn shell_send_rechecks_between_partial_writes_and_closes_on_revocation() {
    let (reader, _reader_peer) = duplex(128);
    let (writer, mut writer_peer) = duplex(1);
    let (core, _incoming) =
        Duplex::start(reader, writer, Role::Core, BindingId::fresh(), GENERATION);
    let admission = Arc::new(TestWriteAdmission(Mutex::new(true)));
    let guarded = core.call_guarded_send(send_request("partial"), deadline(), admission.clone());
    let mut guarded = std::pin::pin!(guarded);
    assert!(std::future::poll_fn(|cx| Poll::Ready(guarded.as_mut().poll(cx).is_pending())).await);
    use tokio::io::AsyncReadExt;
    timeout_at(deadline(), writer_peer.read_u8())
        .await
        .unwrap()
        .unwrap();
    *admission.0.try_lock().unwrap() = false;
    assert!(matches!(guarded.await, Err(CallError::PossiblyWritten)));
    assert!(writer_peer.read_u8().await.is_err());
}

#[tokio::test]
async fn cancelled_shell_snapshot_releases_an_unwritten_frame_without_closing_ipc() {
    let (reader, _reader_peer) = duplex(128);
    let (parked, waiting) = oneshot::channel();
    let (mut writer_peer, writer) = duplex(1024);
    let writer = ParkFirstIo {
        inner: writer,
        write: Some(parked),
        flush: None,
    };
    let (core, _incoming) =
        Duplex::start(reader, writer, Role::Core, BindingId::fresh(), GENERATION);
    let FrameBody::CoreRequest(update) = snapshot(1) else {
        unreachable!()
    };
    let mut stream = Box::pin(core.call_guarded_reply(
        update,
        deadline(),
        Arc::new(TestWriteAdmission(Mutex::new(true))),
    ));
    assert!(std::future::poll_fn(|cx| Poll::Ready(stream.as_mut().poll(cx).is_pending())).await);
    timeout_at(deadline(), waiting).await.unwrap().unwrap();
    drop(stream);

    let ordinary = core.call(snapshot(2), deadline());
    let mut ordinary = std::pin::pin!(ordinary);
    let frame = tokio::select! {
        _ = &mut ordinary => panic!("ordinary call returned before writing"),
        frame = timeout_at(deadline(), read_frame(&mut writer_peer, FRAME_LIMIT)) => frame.unwrap().unwrap(),
    };
    assert_eq!(frame.id, RequestId(4));
}

#[tokio::test]
async fn cancelled_shell_send_during_flush_closes_ipc_without_resuming_flush() {
    let (reader, _reader_peer) = duplex(128);
    let (parked, waiting) = oneshot::channel();
    let (_writer_peer, writer) = duplex(1024);
    let writer = ParkFirstIo {
        inner: writer,
        write: None,
        flush: Some(parked),
    };
    let (core, _incoming) =
        Duplex::start(reader, writer, Role::Core, BindingId::fresh(), GENERATION);
    let mut send = Box::pin(core.call_guarded_send(
        send_request("cancelled during flush"),
        deadline(),
        Arc::new(TestWriteAdmission(Mutex::new(true))),
    ));
    assert!(std::future::poll_fn(|cx| Poll::Ready(send.as_mut().poll(cx).is_pending())).await);
    timeout_at(deadline(), waiting).await.unwrap().unwrap();
    drop(send);
    timeout_at(deadline(), core.closed()).await.unwrap();
    assert!(matches!(
        core.call(snapshot(2), deadline()).await,
        Err(CallError::Unwritten)
    ));
}

struct ParkFirstIo {
    inner: tokio::io::DuplexStream,
    write: Option<oneshot::Sender<()>>,
    flush: Option<oneshot::Sender<()>>,
}

impl AsyncWrite for ParkFirstIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Some(parked) = self.write.take() {
            let _ = parked.send(());
            return Poll::Pending;
        }
        Pin::new(&mut self.inner).poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(parked) = self.flush.take() {
            let _ = parked.send(());
            return Poll::Pending;
        }
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[tokio::test]
async fn disconnect_resolves_every_waiter_once() {
    let (reader, peer) = duplex(128);
    let (sent, first_byte) = oneshot::channel();
    let (core, _incoming) = Duplex::start(
        reader,
        PartialWriter(Some(sent)),
        Role::Core,
        BindingId::fresh(),
        GENERATION,
    );
    let core = Arc::new(core);
    let first = core.clone();
    let partial = tokio::spawn(async move { first.call(snapshot(0), deadline()).await });
    timeout_at(deadline(), first_byte).await.unwrap().unwrap();
    let mut calls = Vec::new();
    for id in 1..APPLICATION_SLOTS {
        let core = core.clone();
        calls.push(tokio::spawn(async move {
            core.call(snapshot(id), deadline()).await
        }));
    }
    timeout_at(deadline(), async {
        while core.0.state.lock().unwrap().pending.len() != APPLICATION_SLOTS {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(peer);
    timeout_at(deadline(), core.closed()).await.unwrap();
    assert!(matches!(
        partial.await.unwrap(),
        Err(CallError::PossiblyWritten)
    ));
    for call in calls {
        assert!(matches!(call.await.unwrap(), Err(CallError::Unwritten)));
    }
    assert!(core.0.state.lock().unwrap().pending.is_empty());
    assert!(matches!(
        core.call(snapshot(99), deadline()).await,
        Err(CallError::Unwritten)
    ));
}

#[tokio::test]
async fn slow_request_does_not_block_peer_or_ingress() {
    let ((core, mut core_in), (provider, mut provider_in)) = endpoints();
    let sender = core.clone();
    let slow = tokio::spawn(async move { sender.call(snapshot(1), deadline()).await });
    let (slow_frame, slow_reply) = recv(&mut provider_in).await;
    let sender = core.clone();
    let fast = tokio::spawn(async move { sender.call(snapshot(2), deadline()).await });
    let (fast_frame, fast_reply) = recv(&mut provider_in).await;
    assert_ne!(slow_frame.id, fast_frame.id);
    let sender = provider.clone();
    let admission = tokio::spawn(async move { sender.call(ingress(), deadline()).await });
    let (inbound, inbound_reply) = recv(&mut core_in).await;
    assert_eq!(
        inbound.id, slow_frame.id,
        "request ID spaces are directional"
    );
    fast_reply.reply(confirmed("fast")).unwrap();
    inbound_reply
        .reply(FrameBody::CoreReply(CoreReply::Admission(
            Admission::Accepted,
        )))
        .unwrap();
    assert!(
        matches!(fast.await.unwrap(), Ok(FrameBody::ProviderReply(ProviderReply::Snapshot(Effect::Confirmed { message_id: Some(id) }))) if id == "fast")
    );
    assert!(matches!(
        admission.await.unwrap(),
        Ok(FrameBody::CoreReply(CoreReply::Admission(
            Admission::Accepted
        )))
    ));
    assert!(!slow.is_finished());
    slow_reply.reply(confirmed("slow")).unwrap();
    assert!(
        matches!(slow.await.unwrap(), Ok(FrameBody::ProviderReply(ProviderReply::Snapshot(Effect::Confirmed { message_id: Some(id) }))) if id == "slow")
    );
}

#[tokio::test]
async fn deadlines_preserve_write_evidence_and_late_reply_isolation() {
    let ((core, _), (_provider, mut incoming)) = endpoints();
    assert!(matches!(
        core.call(snapshot(0), Instant::now()).await,
        Err(CallError::Unwritten)
    ));
    let sender = core.clone();
    let slow = tokio::spawn(async move {
        sender
            .call(snapshot(1), Instant::now() + Duration::from_millis(100))
            .await
    });
    let (_, late_reply) = recv(&mut incoming).await;
    assert!(matches!(
        slow.await.unwrap(),
        Err(CallError::PossiblyWritten)
    ));
    let sender = core.clone();
    let next = tokio::spawn(async move { sender.call(snapshot(2), deadline()).await });
    let (_, next_reply) = recv(&mut incoming).await;
    late_reply.reply(confirmed("late")).unwrap();
    next_reply.reply(confirmed("next")).unwrap();
    assert!(
        matches!(next.await.unwrap(), Ok(FrameBody::ProviderReply(ProviderReply::Snapshot(Effect::Confirmed { message_id: Some(id) }))) if id == "next")
    );
}

#[tokio::test]
async fn broken_pipe_before_the_first_byte_is_unwritten() {
    let (reader, _open_reader_peer) = duplex(128);
    let (writer, writer_peer) = duplex(128);
    drop(writer_peer);
    let (core, _incoming) =
        Duplex::start(reader, writer, Role::Core, BindingId::fresh(), GENERATION);
    assert!(matches!(
        core.call(snapshot(1), deadline()).await,
        Err(CallError::Unwritten)
    ));
    timeout_at(deadline(), core.close_and_wait()).await.unwrap();
}

#[test]
fn activation_debug_and_invalid_frames_do_not_disclose_credentials() {
    let credentials = FeishuActivation {
        app_id: "fixture-app".into(),
        app_secret: "fixture-secret".into(),
        verification_token: Some("fixture-token".into()),
        encrypt_key: Some("fixture-encrypt".into()),
        inbound: Default::default(),
        staging_root: None,
        render_mode: Default::default(),
        streaming: true,
        typing_indicator: true,
    };
    assert_eq!(format!("{credentials:?}"), "FeishuActivation(<redacted>)");
    let frame = Frame {
        binding: BindingId::fresh(),
        generation: Some(1),
        id: RequestId(2),
        body: FrameBody::CoreRequest(CoreRequest::Activate(credentials)),
    };
    assert_eq!(
        encode(&frame, 8).unwrap_err().to_string(),
        "invalid Feishu IPC frame"
    );
}
