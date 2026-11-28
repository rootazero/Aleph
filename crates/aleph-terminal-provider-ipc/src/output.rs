use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use aleph_protocol::pty::PtyScreenFrame;
use aleph_protocol::terminal_provider::{
    Generation, ProviderEvent, ProviderFailure, ProviderFrame, ProviderReply, RequestId,
};
use tokio::io::AsyncWrite;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

use crate::{write_frame, RequestAdmission};

pub const RELIABLE_CAPACITY: usize = 16;

/// One connection's provider-to-host scheduler and its sole pipe writer.
pub fn provider_output() -> (ProviderOutputSender, ProviderOutputReceiver) {
    let shared = Arc::new(Shared {
        queue: Mutex::new(Queue::default()),
        wake: Notify::new(),
        reliable_slots: Arc::new(Semaphore::new(RELIABLE_CAPACITY)),
    });
    let sender = ProviderOutputSender(Arc::new(Producers {
        shared: Arc::clone(&shared),
    }));
    (sender, ProviderOutputReceiver(shared))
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
    id: String,
    // Checked and set under the output queue lock, together with screen removal.
    exited: AtomicBool,
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Notify,
    reliable_slots: Arc<Semaphore>,
}

struct Producers {
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Queue {
    reliable: VecDeque<ReliableFrame>,
    screens: VecDeque<(Arc<SessionKey>, PtyScreenFrame)>,
    sessions: Vec<Weak<SessionKey>>,
    producers_gone: bool,
    receiver_gone: bool,
}

struct ReliableFrame {
    frame: ProviderFrame,
    capacity: OwnedSemaphorePermit,
    admission: Option<RequestAdmission>,
}

impl ProviderOutputSender {
    /// Bind a fresh Core-assigned session ID and share clones with its producers.
    /// Handles for the same live key share the same screen slot and exit state.
    /// Core never reuses an ID within a generation. Queue the spawn response
    /// before allowing the handle's events to reach the writer.
    pub fn session(&self, generation: Generation, session_id: String) -> SessionOutput {
        let mut queue = self.0.shared.queue.lock().unwrap();
        queue.sessions.retain(|key| key.strong_count() != 0);
        let key = queue
            .sessions
            .iter()
            .filter_map(Weak::upgrade)
            .find(|key| key.generation == generation && key.id == session_id)
            .unwrap_or_else(|| {
                let key = Arc::new(SessionKey {
                    generation,
                    id: session_id,
                    exited: AtomicBool::new(false),
                });
                queue.sessions.push(Arc::downgrade(&key));
                key
            });
        SessionOutput {
            sender: self.clone(),
            key,
        }
    }

    /// Queue a hello, response, or stopped acknowledgement in the reliable FIFO.
    /// After this returns, the writer owns the frame and its capacity credit.
    pub async fn send_reliable(&self, frame: ProviderFrame) -> io::Result<()> {
        if matches!(frame, ProviderFrame::Event { .. }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "use the session output handle for events",
            ));
        }
        self.0.shared.send_reliable(frame, None, None).await
    }

    /// Queue an admitted response and give its request credit to the pipe writer.
    /// Both credits are held until delivery or destroyed on connection failure.
    pub async fn send_response(
        &self,
        generation: Generation,
        id: RequestId,
        result: Result<ProviderReply, ProviderFailure>,
        admission: RequestAdmission,
    ) -> io::Result<()> {
        self.0
            .shared
            .send_reliable(
                ProviderFrame::Response {
                    generation,
                    id,
                    result,
                },
                None,
                Some(admission),
            )
            .await
    }
}

impl SessionOutput {
    /// Queue or replace one pending screen. Publish in sequence order from the
    /// session's VT event source. Replacements preserve the public sequence gap
    /// so subscribers can resynchronize with a Snapshot request.
    pub fn publish_screen(&self, frame: PtyScreenFrame) -> io::Result<()> {
        if frame.session_id != self.key.id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "screen belongs to a different terminal session",
            ));
        }
        let shared = &self.sender.0.shared;
        let mut queue = shared.queue.lock().unwrap();
        if queue.receiver_gone {
            return Err(closed());
        }
        if self.key.exited.load(Ordering::Relaxed) {
            return Err(session_exited());
        }
        if let Some((_, pending)) = queue
            .screens
            .iter_mut()
            .find(|(key, _)| Arc::ptr_eq(key, &self.key))
        {
            *pending = frame;
        } else {
            queue.screens.push_back((Arc::clone(&self.key), frame));
        }
        drop(queue);
        shared.wake.notify_one();
        Ok(())
    }

    /// Queue the reliable exit and seal this session's screen lane atomically.
    /// While waiting for capacity the exit owner must retain this future or close
    /// the connection. Once queued, late screens are rejected by every clone.
    pub async fn send_exit(&self, exit_code: Option<u32>, screen: String) -> io::Result<()> {
        let frame = ProviderFrame::Event {
            generation: self.key.generation,
            session_id: self.key.id.clone(),
            event: ProviderEvent::Exit { exit_code, screen },
        };
        self.sender
            .0
            .shared
            .send_reliable(frame, Some(&self.key), None)
            .await
    }
}

impl Shared {
    async fn send_reliable(
        &self,
        frame: ProviderFrame,
        exit: Option<&Arc<SessionKey>>,
        admission: Option<RequestAdmission>,
    ) -> io::Result<()> {
        let capacity = Arc::clone(&self.reliable_slots)
            .acquire_owned()
            .await
            .map_err(|_| closed())?;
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
        }
        queue.reliable.push_back(ReliableFrame {
            frame,
            capacity,
            admission,
        });
        drop(queue);
        self.wake.notify_one();
        Ok(())
    }
}

impl ProviderOutputReceiver {
    /// Write and flush the next frame. Reliable frames are selected in enqueue
    /// order ahead of screens. A screen already selected finishes before a later
    /// exit; exit enqueue purges any pending screen for that session.
    ///
    /// Returns `false` after all senders have dropped and their queues are drained.
    /// The delivery credit stays held until the write and flush finish. On write
    /// error or cancellation, discard both this receiver and its pipe. A selected
    /// frame may have been partially sent.
    pub async fn write_next(&mut self, writer: &mut (impl AsyncWrite + Unpin)) -> io::Result<bool> {
        let (frame, _capacity, _admission) = loop {
            {
                let mut queue = self.0.queue.lock().unwrap();
                if let Some(delivery) = queue.reliable.pop_front() {
                    break (delivery.frame, Some(delivery.capacity), delivery.admission);
                }
                if let Some((key, frame)) = queue.screens.pop_front() {
                    break (
                        ProviderFrame::Event {
                            generation: key.generation,
                            session_id: key.id.clone(),
                            event: ProviderEvent::Screen(frame),
                        },
                        None,
                        None,
                    );
                }
                if queue.producers_gone {
                    return Ok(false);
                }
            }
            // There is one consumer. notify_one retains a wake issued between
            // the empty-queue check and registering this wait.
            self.0.wake.notified().await;
        };
        write_frame(writer, &frame).await?;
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
        self.0.reliable_slots.close();
        let mut queue = self.0.queue.lock().unwrap();
        queue.receiver_gone = true;
        queue.reliable.clear();
        queue.screens.clear();
        queue.sessions.clear();
    }
}

fn closed() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "terminal provider output receiver closed",
    )
}

fn session_exited() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "terminal session already exited")
}
