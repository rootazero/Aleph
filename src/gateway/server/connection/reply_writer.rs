//! FIFO responses with a fixed backlog. A slow peer is disconnected on overflow.

use tokio::sync::{mpsc, oneshot};

use super::{
    dispatch::DispatchPeer,
    event_admission::{admit_event, DirectoryAdmission, EventVerdict},
    ConnectionContext,
};

pub(super) struct Writes<T>(mpsc::Sender<Write<T>>);

enum Pending<T> {
    Ready(T),
    ChatPresentation(T),
    DirectoryInvalidation(T, Box<DirectoryAdmission>),
    Plan(String),
}

pub(super) struct Write<T> {
    frame: Pending<T>,
    pub(super) sent: oneshot::Sender<()>,
}

impl<T> Writes<T> {
    // A lost peer ends the writer immediately, even if more frames are ready.
    // A stale event alone is acknowledged and skipped within this FIFO.
    pub(super) async fn next_frame(
        replies: &mut mpsc::Receiver<Write<T>>,
        ctx: &ConnectionContext,
        conn_id: &str,
        peer: &DispatchPeer,
        encode_plan: impl Fn(String) -> Option<T>,
    ) -> Option<(T, oneshot::Sender<()>)> {
        while let Some(Write { frame, sent }) = replies.recv().await {
            let frame = match frame {
                Pending::Ready(frame) => frame,
                Pending::ChatPresentation(frame) => {
                    peer.snapshot().await?;
                    frame
                }
                Pending::DirectoryInvalidation(frame, admission) => {
                    peer.snapshot().await?;
                    let admitted = admission.still_admitted(ctx, conn_id).await;
                    // Device revocation during session I/O still closes the peer.
                    peer.snapshot().await?;
                    if !admitted {
                        let _ = sent.send(());
                        continue;
                    }
                    frame
                }
                Pending::Plan(wire) => {
                    peer.snapshot().await?;
                    let EventVerdict::Send(wire) = admit_event(ctx, conn_id, None, wire).await
                    else {
                        let _ = sent.send(());
                        continue;
                    };
                    let Some(frame) = encode_plan(wire) else {
                        continue;
                    };
                    frame
                }
            };
            return Some((frame, sent));
        }
        None
    }

    pub(super) fn queue(capacity: usize) -> (Self, mpsc::Receiver<Write<T>>) {
        let (tx, rx) = mpsc::channel(capacity);
        (Self(tx), rx)
    }

    pub(super) fn enqueue(&self, frame: T) -> Option<oneshot::Receiver<()>> {
        self.push(Pending::Ready(frame))
    }

    pub(super) fn enqueue_chat_presentation(&self, frame: T) -> Option<oneshot::Receiver<()>> {
        self.push(Pending::ChatPresentation(frame))
    }

    pub(super) fn enqueue_directory_invalidation(
        &self,
        frame: T,
        admission: Box<DirectoryAdmission>,
    ) -> Option<oneshot::Receiver<()>> {
        self.push(Pending::DirectoryInvalidation(frame, admission))
    }

    pub(super) fn enqueue_plan(&self, wire: String) -> Option<oneshot::Receiver<()>> {
        self.push(Pending::Plan(wire))
    }

    fn push(&self, frame: Pending<T>) -> Option<oneshot::Receiver<()>> {
        let (sent, ack) = oneshot::channel();
        self.0.try_send(Write { frame, sent }).ok()?;
        Some(ack)
    }

    pub(super) async fn flush(&self, frame: T) -> Option<()> {
        self.enqueue(frame)?.await.ok()
    }
}
