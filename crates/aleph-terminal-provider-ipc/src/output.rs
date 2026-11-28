use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use aleph_protocol::pty::PtyScreenFrame;
use aleph_protocol::terminal_provider::{
    Generation, HostFrame, ProviderEvent, ProviderFailure, ProviderFrame, ProviderOperation,
    ProviderReply, MAX_TERMINAL_PROVIDER_LABEL_BYTES, MAX_TERMINAL_PROVIDER_SESSION_ID_BYTES,
    MAX_TERMINAL_PROVIDER_STRING_BYTES,
};
use tokio::io::AsyncWrite;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

use crate::framing::EncodedFrame;
use crate::{request_channel, RequestPermit, RequestReceiver, RequestSender, MAX_MESSAGE_BYTES};

pub const RELIABLE_CAPACITY: usize = 16;
const SMALL_RELIABLE_BYTES: usize = 512 * 1024;
const SCREEN_BUDGET: usize = MAX_MESSAGE_BYTES;
// Include room for the queue entry, key and queue growth, even for tiny frames.
const SCREEN_ENTRY_BYTES: usize = 512;

/// Create the provider's paired request channel and output scheduler.
/// The reader admits requests through this sender and one task owns the writer.
pub fn provider_connection() -> (
    RequestSender<HostFrame>,
    RequestReceiver<HostFrame>,
    ProviderOutputSender,
    ProviderOutputReceiver,
) {
    let (requests, worker) = request_channel();
    let shared = Arc::new(Shared {
        request_slots: Arc::clone(requests.slots()),
        queue: Mutex::new(Queue::default()),
        wake: Notify::new(),
        screen_space: Notify::new(),
        screen_builder: Arc::new(Semaphore::new(1)),
        reliable_slots: Arc::new(Semaphore::new(RELIABLE_CAPACITY)),
        large_reliable: Arc::new(Semaphore::new(1)),
    });
    let sender = ProviderOutputSender(Arc::new(Producers {
        shared: Arc::clone(&shared),
    }));
    (requests, worker, sender, ProviderOutputReceiver(shared))
}

#[derive(Clone)]
pub struct ProviderOutputSender(Arc<Producers>);

pub struct ProviderOutputReceiver(Arc<Shared>);

/// The publisher for one Core-assigned session ID in one generation.
#[derive(Clone)]
pub struct SessionOutput {
    sender: ProviderOutputSender,
    key: Arc<SessionKey>,
}

struct SessionKey {
    generation: Generation,
    id: Box<str>,
    // Checked and set under the output queue lock, together with screen removal.
    exited: AtomicBool,
    screen_selected: Notify,
}

struct Shared {
    request_slots: Arc<Semaphore>,
    queue: Mutex<Queue>,
    wake: Notify,
    screen_space: Notify,
    screen_builder: Arc<Semaphore>,
    reliable_slots: Arc<Semaphore>,
    large_reliable: Arc<Semaphore>,
}

struct Producers {
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Queue {
    reliable: VecDeque<ReliableFrame>,
    screens: VecDeque<(Arc<SessionKey>, EncodedFrame)>,
    screen_writing: usize,
    sessions: Vec<Weak<SessionKey>>,
    producers_gone: bool,
    receiver_gone: bool,
}

struct ReliableCredits {
    _slot: OwnedSemaphorePermit,
    large: Option<OwnedSemaphorePermit>,
}

struct ReliableFrame {
    frame: EncodedFrame,
    _credits: ReliableCredits,
    _request: Option<RequestPermit>,
}

/// Capacity to construct and send one matching response. Build the reply only
/// after reservation, including snapshot capture and journal text construction.
#[must_use]
pub struct ResponseReservation {
    sender: ProviderOutputSender,
    credits: ReliableCredits,
    request: RequestPermit,
}

impl ProviderOutputSender {
    /// Bind a fresh Core-assigned session ID and share clones with its producers.
    /// Handles for the same live key share the screen slot and exit state. Core
    /// never reuses an ID within a generation. Enqueue the spawn reply first.
    pub fn session(&self, generation: Generation, session_id: String) -> io::Result<SessionOutput> {
        if session_id.len() > MAX_TERMINAL_PROVIDER_SESSION_ID_BYTES {
            return Err(invalid("terminal provider session ID exceeds byte limit"));
        }
        let mut queue = self.0.shared.queue.lock().unwrap();
        if queue.receiver_gone {
            return Err(closed());
        }
        queue.sessions.retain(|key| key.strong_count() != 0);
        let key = queue
            .sessions
            .iter()
            .filter_map(Weak::upgrade)
            .find(|key| key.generation == generation && key.id.as_ref() == session_id)
            .unwrap_or_else(|| {
                let key = Arc::new(SessionKey {
                    generation,
                    id: session_id.into_boxed_str(),
                    exited: AtomicBool::new(false),
                    screen_selected: Notify::new(),
                });
                queue.sessions.push(Arc::downgrade(&key));
                key
            });
        Ok(SessionOutput {
            sender: self.clone(),
            key,
        })
    }

    pub async fn send_hello(
        &self,
        protocol: u16,
        generation: Generation,
        nonce: [u8; 16],
        revision: &str,
        operations: &[ProviderOperation],
    ) -> io::Result<()> {
        if revision.len() > MAX_TERMINAL_PROVIDER_LABEL_BYTES || operations.len() > 6 {
            return Err(invalid("terminal provider hello exceeds field limit"));
        }
        let shared = &self.0.shared;
        let credits = shared.reserve_reliable(false).await?;
        shared.enqueue_reliable(
            ProviderFrame::Hello {
                protocol,
                generation,
                nonce,
                revision: revision.into(),
                operations: operations.into(),
            },
            credits,
            None,
            None,
        )
    }

    pub async fn send_stopped(&self, generation: Generation) -> io::Result<()> {
        let shared = &self.0.shared;
        let credits = shared.reserve_reliable(false).await?;
        shared.enqueue_reliable(ProviderFrame::Stopped { generation }, credits, None, None)
    }

    /// Wait before building a response. Cancellation drops the supplied request
    /// credit. The connection owner drives an admitted request to delivery or
    /// closes the connection if settlement is abandoned.
    pub async fn reserve_response(
        &self,
        request: RequestPermit,
    ) -> io::Result<ResponseReservation> {
        if !request.belongs_to(&self.0.shared.request_slots) {
            return Err(invalid(
                "terminal provider request belongs to another connection",
            ));
        }
        let large = matches!(
            request.operation,
            ProviderOperation::Snapshot | ProviderOperation::Close
        );
        let credits = self.0.shared.reserve_reliable(large).await?;
        Ok(ResponseReservation {
            sender: self.clone(),
            credits,
            request,
        })
    }
}

impl ResponseReservation {
    /// Encode and enqueue the one response identified by this reservation.
    /// The writer retains both credits through successful flush or teardown.
    pub fn send_response(self, result: Result<ProviderReply, ProviderFailure>) -> io::Result<()> {
        if let Ok(reply) = &result {
            if reply.operation() != self.request.operation {
                return Err(invalid(
                    "terminal provider reply does not match request operation",
                ));
            }
            if let ProviderReply::Close { screen } = reply {
                check_journal(screen)?;
            }
        }
        self.sender.0.shared.enqueue_reliable(
            ProviderFrame::Response {
                generation: self.request.generation,
                id: self.request.id,
                result,
            },
            self.credits,
            Some(self.request),
            None,
        )
    }
}

impl SessionOutput {
    /// Reserve the sole staging buffer before building a screen. Enqueue waits
    /// if other sessions occupy the byte budget, including a selected write.
    /// Same-session replacement preserves the source sequence for gap recovery.
    /// Capture inside the closure in sequence order. Return `None` for a quiet
    /// session. If a capture is abandoned, the next publication keeps the gap.
    pub async fn publish_screen(
        &self,
        capture: impl FnOnce() -> Option<PtyScreenFrame>,
    ) -> io::Result<()> {
        let shared = &self.sender.0.shared;
        let _builder = acquire(&shared.screen_builder).await?;
        {
            let queue = shared.queue.lock().unwrap();
            self.check_open(&queue)?;
        }
        let Some(screen) = capture() else {
            return Ok(());
        };
        if screen.session_id != self.key.id.as_ref() {
            return Err(invalid("screen belongs to a different terminal session"));
        }
        let frame = EncodedFrame::new(
            &ProviderFrame::Event {
                generation: self.key.generation,
                session_id: self.key.id.to_string(),
                event: ProviderEvent::Screen(screen),
            },
            SCREEN_BUDGET - SCREEN_ENTRY_BYTES,
        )?;
        let cost = screen_cost(&frame);
        loop {
            {
                let mut queue = shared.queue.lock().unwrap();
                self.check_open(&queue)?;
                let mut pending = None;
                let mut used = queue.screen_writing;
                for (index, (key, encoded)) in queue.screens.iter().enumerate() {
                    if Arc::ptr_eq(key, &self.key) {
                        pending = Some(index);
                    } else {
                        used += screen_cost(encoded);
                    }
                }
                if cost <= SCREEN_BUDGET - used {
                    if let Some(index) = pending {
                        queue.screens[index].1 = frame;
                    } else {
                        queue.screens.push_back((Arc::clone(&self.key), frame));
                    }
                    drop(queue);
                    shared.wake.notify_one();
                    return Ok(());
                }
            }
            // Only the staging owner can wait for space. notify_one retains a
            // wake between the budget check and registering this wait.
            shared.screen_space.notified().await;
        }
    }

    /// Wait until the sole writer has taken this session's pending screen.
    /// That screen will finish writing before the writer can take a later Exit.
    pub async fn flush_screen(&self) -> io::Result<()> {
        let shared = &self.sender.0.shared;
        loop {
            let selected = self.key.screen_selected.notified();
            tokio::pin!(selected);
            selected.as_mut().enable();
            {
                let queue = shared.queue.lock().unwrap();
                self.check_open(&queue)?;
                if !queue
                    .screens
                    .iter()
                    .any(|(pending, _)| Arc::ptr_eq(pending, &self.key))
                {
                    return Ok(());
                }
            }
            selected.await;
        }
    }

    fn check_open(&self, queue: &Queue) -> io::Result<()> {
        if queue.receiver_gone {
            return Err(closed());
        }
        if self.key.exited.load(Ordering::Relaxed) {
            return Err(session_exited());
        }
        Ok(())
    }

    /// Reserve before capturing the journal text. Exit atomically seals the
    /// session and removes its pending screen when it enters the reliable FIFO.
    pub async fn send_exit(
        &self,
        exit_code: Option<u32>,
        capture: impl FnOnce() -> String,
    ) -> io::Result<()> {
        let shared = &self.sender.0.shared;
        let credits = shared.reserve_reliable(true).await?;
        {
            let queue = shared.queue.lock().unwrap();
            self.check_open(&queue)?;
        }
        let screen = capture();
        check_journal(&screen)?;
        shared.enqueue_reliable(
            ProviderFrame::Event {
                generation: self.key.generation,
                session_id: self.key.id.to_string(),
                event: ProviderEvent::Exit { exit_code, screen },
            },
            credits,
            None,
            Some(&self.key),
        )
    }
}

impl Shared {
    async fn reserve_reliable(&self, large: bool) -> io::Result<ReliableCredits> {
        let large = if large {
            Some(acquire(&self.large_reliable).await?)
        } else {
            None
        };
        let slot = acquire(&self.reliable_slots).await?;
        Ok(ReliableCredits { _slot: slot, large })
    }

    fn enqueue_reliable(
        &self,
        frame: ProviderFrame,
        credits: ReliableCredits,
        request: Option<RequestPermit>,
        exit: Option<&Arc<SessionKey>>,
    ) -> io::Result<()> {
        let max_bytes = if credits.large.is_some() {
            MAX_MESSAGE_BYTES
        } else {
            SMALL_RELIABLE_BYTES
        };
        let encoded = EncodedFrame::new(&frame, max_bytes)?;
        drop(frame);
        let mut queue = self.queue.lock().unwrap();
        if queue.receiver_gone {
            return Err(closed());
        }
        if let Some(key) = exit {
            if key.exited.swap(true, Ordering::Relaxed) {
                return Err(session_exited());
            }
            queue
                .screens
                .retain(|(pending, _)| !Arc::ptr_eq(pending, key));
            self.screen_space.notify_one();
            key.screen_selected.notify_waiters();
        }
        queue.reliable.push_back(ReliableFrame {
            frame: encoded,
            _credits: credits,
            _request: request,
        });
        drop(queue);
        self.wake.notify_one();
        Ok(())
    }
}

struct ScreenDelivery<'a> {
    frame: EncodedFrame,
    _charge: ScreenCharge<'a>,
}

struct ScreenCharge<'a>(&'a Shared);

impl Drop for ScreenCharge<'_> {
    fn drop(&mut self) {
        self.0.queue.lock().unwrap().screen_writing = 0;
        self.0.screen_space.notify_one();
    }
}

enum Delivery<'a> {
    Reliable(ReliableFrame),
    Screen(ScreenDelivery<'a>),
}

impl ProviderOutputReceiver {
    /// Write and flush the next frame. Reliable frames are selected in enqueue
    /// order ahead of screens. A selected screen finishes before a later exit.
    ///
    /// Returns `false` after all senders have dropped and queues have drained.
    /// On write error or cancellation, discard this receiver and its pipe. A
    /// selected message may have been partially sent.
    pub async fn write_next(&mut self, writer: &mut (impl AsyncWrite + Unpin)) -> io::Result<bool> {
        let delivery = loop {
            {
                let mut queue = self.0.queue.lock().unwrap();
                if let Some(frame) = queue.reliable.pop_front() {
                    break Delivery::Reliable(frame);
                }
                if let Some((key, frame)) = queue.screens.pop_front() {
                    key.screen_selected.notify_waiters();
                    queue.screen_writing = screen_cost(&frame);
                    break Delivery::Screen(ScreenDelivery {
                        frame,
                        _charge: ScreenCharge(&self.0),
                    });
                }
                if queue.producers_gone {
                    return Ok(false);
                }
            }
            // The sole consumer cannot miss a wake issued before it waits.
            self.0.wake.notified().await;
        };
        let frame = match &delivery {
            Delivery::Reliable(delivery) => &delivery.frame,
            Delivery::Screen(delivery) => &delivery.frame,
        };
        frame.write_to(writer).await?;
        Ok(true)
    }
}

impl Drop for Producers {
    fn drop(&mut self) {
        self.shared.queue.lock().unwrap().producers_gone = true;
        self.shared.wake.notify_one();
    }
}

impl Drop for ProviderOutputReceiver {
    fn drop(&mut self) {
        let mut queue = self.0.queue.lock().unwrap();
        queue.receiver_gone = true;
        queue.reliable.clear();
        queue.screens.clear();
        for key in queue.sessions.drain(..).filter_map(|key| key.upgrade()) {
            key.screen_selected.notify_waiters();
        }
        self.0.reliable_slots.close();
        self.0.large_reliable.close();
        self.0.screen_builder.close();
        self.0.screen_space.notify_one();
    }
}

async fn acquire(slots: &Arc<Semaphore>) -> io::Result<OwnedSemaphorePermit> {
    Arc::clone(slots)
        .acquire_owned()
        .await
        .map_err(|_| closed())
}

fn screen_cost(frame: &EncodedFrame) -> usize {
    frame.retained_bytes() + SCREEN_ENTRY_BYTES
}

fn check_journal(screen: &str) -> io::Result<()> {
    if screen.len() > MAX_TERMINAL_PROVIDER_STRING_BYTES {
        return Err(invalid("terminal provider journal exceeds text limit"));
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn closed() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "terminal provider output receiver closed",
    )
}

fn session_exited() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "terminal provider output session exited",
    )
}
