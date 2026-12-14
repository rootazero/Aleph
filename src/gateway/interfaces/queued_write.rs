use crate::event::global_bus::{current_delivery, LiveDelivery};
use std::future::Future;
use tokio::sync::oneshot;

pub type WriteCommand = (QueuedWrite, oneshot::Sender<Result<(), String>>);

pub(crate) async fn write_command(
    (command, mut ack): WriteCommand,
    writer: &mut (impl tokio::io::AsyncWrite + Unpin),
) -> std::io::Result<()> {
    let result = match write_bytes(
        command.delivery,
        &mut ack,
        command.text.as_bytes(),
        writer,
        false,
    )
    .await
    {
        Ok(false) => return Ok(()),
        result => result.map(|_| ()),
    };
    let _ = ack.send(
        result
            .as_ref()
            .map(|_| ())
            .map_err(|e| format!("write failed, delivery uncertain: {e}")),
    );
    result
}

/// False means no bytes were accepted and the next frame may reuse this stream.
pub(crate) async fn write_frame<A>(
    delivery: Option<LiveDelivery>,
    ack: &mut oneshot::Sender<A>,
    bytes: &[u8],
    writer: &mut (impl tokio::io::AsyncWrite + Unpin),
) -> std::io::Result<bool> {
    write_bytes(delivery, ack, bytes, writer, true).await
}

async fn write_bytes<A>(
    delivery: Option<LiveDelivery>,
    ack: &mut oneshot::Sender<A>,
    bytes: &[u8],
    writer: &mut (impl tokio::io::AsyncWrite + Unpin),
    flush: bool,
) -> std::io::Result<bool> {
    use tokio::io::AsyncWriteExt;
    let mut submitted = false;
    let progress = &mut submitted;
    match run_guarded(delivery, ack, || async move {
        let first = writer.write(bytes).await?;
        *progress = first != 0;
        if first == 0 && !bytes.is_empty() {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        writer.write_all(&bytes[first..]).await?;
        if flush {
            writer.flush().await?;
        }
        Ok(())
    })
    .await
    {
        Outcome::Skipped => Ok(false),
        Outcome::Interrupted if !submitted => Ok(false),
        Outcome::Interrupted => Err(std::io::Error::other(
            "interrupted write, delivery uncertain",
        )),
        Outcome::Finished(result) => result.map(|_| true),
    }
}

pub struct QueuedWrite {
    text: String,
    delivery: Option<LiveDelivery>,
}

pub(crate) enum Outcome<T> {
    Skipped,
    Interrupted,
    Finished(T),
}

impl QueuedWrite {
    pub(crate) fn new(text: String) -> Self {
        Self {
            text,
            delivery: current_delivery(),
        }
    }

    pub(crate) fn is_guarded(&self) -> bool {
        self.delivery.is_some()
    }

    pub(crate) async fn run<A, F: Future>(
        self,
        ack: &mut oneshot::Sender<A>,
        write: impl FnOnce(String) -> F,
    ) -> Outcome<F::Output> {
        run_guarded(self.delivery, ack, || write(self.text)).await
    }
}

async fn run_guarded<A, F: Future>(
    delivery: Option<LiveDelivery>,
    ack: &mut oneshot::Sender<A>,
    write: impl FnOnce() -> F,
) -> Outcome<F::Output> {
    let Some(delivery) = delivery else {
        return Outcome::Finished(write().await);
    };
    let mut started = false;
    let result = {
        let mut pending = std::pin::pin!(delivery.run(async {
            started = true;
            write().await
        }));
        loop {
            tokio::select! {
                biased;
                _ = ack.closed() => break None,
                result = &mut pending => break result,
                // Role and policy changes need not wake a full socket.
                _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {}
            }
        }
    };
    match result {
        Some(value) => Outcome::Finished(value),
        None if started => Outcome::Interrupted,
        None => Outcome::Skipped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::global_bus::DeliveryGuard;
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        Arc,
    };

    struct Source(AtomicBool);
    impl DeliveryGuard for Source {
        fn submit(&self, write: Box<dyn FnOnce() + '_>) {
            if self.0.load(SeqCst) {
                write()
            }
        }
    }

    #[tokio::test]
    async fn shell_queue_preserves_ordinary_writes_when_a_full_socket_loses_authority() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for cancel in [true, false] {
            let source = Arc::new(Source(AtomicBool::new(true)));
            let delivery = LiveDelivery::new(source.clone());
            let (mut writer, mut peer) = tokio::io::duplex(1);
            writer.write_all(b"a").await.unwrap();
            let (ack, reply) = oneshot::channel();
            let frame = delivery
                .run(async { QueuedWrite::new("x".into()) })
                .await
                .unwrap();
            let (ready, parked) = oneshot::channel();
            let socket = tokio::spawn(async move {
                {
                    let mut write = std::pin::pin!(write_command((frame, ack), &mut writer));
                    std::future::poll_fn(|cx| {
                        assert!(write.as_mut().poll(cx).is_pending());
                        std::task::Poll::Ready(())
                    })
                    .await;
                    ready.send(()).unwrap();
                    write.await.unwrap();
                }
                writer
            });
            parked.await.unwrap();
            if cancel {
                drop(reply);
            } else {
                source.0.store(false, SeqCst);
            }
            let mut writer = tokio::time::timeout(std::time::Duration::from_secs(2), socket)
                .await
                .expect("blocked write never rechecked its source")
                .unwrap();
            assert_eq!(peer.read_u8().await.unwrap(), b'a');
            let (ack, reply) = oneshot::channel();
            write_command((QueuedWrite::new("b".into()), ack), &mut writer)
                .await
                .unwrap();
            reply.await.unwrap().unwrap();
            assert_eq!(peer.read_u8().await.unwrap(), b'b');
        }
    }

    #[tokio::test]
    async fn shell_queue_skips_cancelled_binary_frames_without_losing_the_next_reply() {
        use tokio::io::AsyncReadExt;
        let source = Arc::new(Source(AtomicBool::new(true)));
        let delivery = LiveDelivery::new(source.clone());
        let (mut writer, mut peer) = tokio::io::duplex(64);
        for cancel in [true, false] {
            let queued = delivery.run(async { current_delivery() }).await.unwrap();
            let (mut ack, reply) = oneshot::channel::<()>();
            if cancel {
                drop(reply);
            } else {
                source.0.store(false, SeqCst);
            }
            assert!(!write_frame(queued, &mut ack, &[0, 1, 0xff], &mut writer)
                .await
                .unwrap());
        }
        let (mut ack, reply) = oneshot::channel::<()>();
        drop(reply);
        assert!(write_frame(None, &mut ack, &[0, 1, 0xfe], &mut writer)
            .await
            .unwrap());
        drop(writer);
        let mut bytes = Vec::new();
        peer.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(bytes, [0, 1, 0xfe]);
        // A buffered writer can accept the whole frame before the pipe is writable.
        for cancel in [true, false] {
            let source = Arc::new(Source(AtomicBool::new(true)));
            let delivery = LiveDelivery::new(source.clone());
            let (mut sink, mut reader) = tokio::io::duplex(1);
            tokio::io::AsyncWriteExt::write_all(&mut sink, b"a")
                .await
                .unwrap();
            let mut buffer = tokio::io::BufWriter::new(sink);
            let (mut ack, reply) = oneshot::channel::<()>();
            let mut pending =
                std::pin::pin!(write_frame(Some(delivery), &mut ack, b"b", &mut buffer));
            std::future::poll_fn(|cx| {
                assert!(
                    pending.as_mut().poll(cx).is_pending(),
                    "flush finished before pipe drained"
                );
                std::task::Poll::Ready(())
            })
            .await;
            if cancel {
                drop(reply);
            } else {
                source.0.store(false, SeqCst);
            }
            assert!(
                tokio::time::timeout(std::time::Duration::from_secs(2), pending)
                    .await
                    .unwrap()
                    .is_err()
            );
            assert_eq!(reader.read_u8().await.unwrap(), b'a');
        }
    }

    #[tokio::test]
    async fn shell_queue_keeps_revoked_bytes_out_of_the_socket() {
        use tokio::io::AsyncReadExt;
        let source = Arc::new(Source(AtomicBool::new(true)));
        let delivery = LiveDelivery::new(source.clone());
        let (mut writer, mut peer) = tokio::io::duplex(1);
        let (ack, reply) = oneshot::channel();
        let frame = delivery
            .run(async { QueuedWrite::new("abcd".into()) })
            .await
            .unwrap();
        let mut bytes = vec![0];
        {
            let mut socket = std::pin::pin!(write_command((frame, ack), &mut writer));
            std::future::poll_fn(|cx| {
                assert!(socket.as_mut().poll(cx).is_pending());
                std::task::Poll::Ready(())
            })
            .await;
            source.0.store(false, SeqCst);
            peer.read_exact(&mut bytes).await.unwrap();
            assert!(matches!(
                std::future::poll_fn(|cx| std::task::Poll::Ready(socket.as_mut().poll(cx))).await,
                std::task::Poll::Ready(Err(_))
            ));
        }
        drop(writer);
        assert!(reply.await.unwrap().is_err());
        peer.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(bytes, b"a");
    }

    #[tokio::test]
    async fn shell_queue_fences_cancelled_stale_and_partial_writes() {
        let source = Arc::new(Source(AtomicBool::new(true)));
        let delivery = LiveDelivery::new(source.clone());
        let writes = AtomicUsize::new(0);
        let write = |_| async {
            writes.fetch_add(1, SeqCst);
        };
        let capture = || delivery.run(async { QueuedWrite::new("message".into()) });
        let cancelled = capture().await.unwrap();
        let stale = capture().await.unwrap();
        let partial = capture().await.unwrap();
        let (mut ack, rx) = oneshot::channel::<()>();
        drop(rx);
        assert!(matches!(
            cancelled.run(&mut ack, write).await,
            Outcome::Skipped
        ));
        let (mut ack, _rx) = oneshot::channel::<()>();
        source.0.store(false, SeqCst);
        assert!(matches!(stale.run(&mut ack, write).await, Outcome::Skipped));
        assert_eq!(writes.load(SeqCst), 0);
        source.0.store(true, SeqCst);
        let result = partial
            .run(&mut ack, |_| async {
                writes.fetch_add(1, SeqCst);
                source.0.store(false, SeqCst);
                tokio::task::yield_now().await;
                writes.fetch_add(1, SeqCst);
            })
            .await;
        assert!(matches!(result, Outcome::Interrupted));
        assert_eq!(writes.load(SeqCst), 1);
        assert!(matches!(
            QueuedWrite::new("ordinary".into())
                .run(&mut ack, write)
                .await,
            Outcome::Finished(())
        ));
        assert_eq!(writes.load(SeqCst), 2);
    }
}
