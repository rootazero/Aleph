use std::io;
use std::sync::Arc;

use aleph_protocol::terminal_provider::{
    Generation, HostFrame, ProviderOperation, ProviderRequest, RequestId,
};

use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore, TryAcquireError};

pub const MAX_IN_FLIGHT: usize = 8;

/// Create one connection's request queue. Its admission permit covers reservation,
/// queueing, and submitted work until the connection owner settles the request.
pub fn request_channel<T>() -> (RequestSender<T>, RequestReceiver<T>) {
    // Every message owns one of eight credits, including after it is dequeued.
    let (sender, receiver) = mpsc::unbounded_channel();
    let slots = Arc::new(Semaphore::new(MAX_IN_FLIGHT));
    (
        RequestSender {
            sender,
            slots: Arc::clone(&slots),
        },
        RequestReceiver { receiver, slots },
    )
}

pub struct RequestSender<T> {
    sender: mpsc::UnboundedSender<AdmittedRequest<T>>,
    slots: Arc<Semaphore>,
}

pub struct RequestReceiver<T> {
    receiver: mpsc::UnboundedReceiver<AdmittedRequest<T>>,
    slots: Arc<Semaphore>,
}

/// An acquired slot before submission. Dropping it releases the slot.
#[must_use]
pub struct RequestReservation<T> {
    sender: mpsc::UnboundedSender<AdmittedRequest<T>>,
    admission: RequestAdmission,
}

/// Kept by the connection owner through settlement, even if the caller leaves.
#[must_use]
pub struct RequestAdmission {
    permit: OwnedSemaphorePermit,
}

pub struct AdmittedRequest<T> {
    request: T,
    admission: RequestAdmission,
}

impl<T> AdmittedRequest<T> {
    /// Retain the admission separately from the host-side pending request.
    pub fn into_parts(self) -> (T, RequestAdmission) {
        (self.request, self.admission)
    }
}

/// One response credit bound to an admitted host request. Only the worker
/// request queue can mint it, and sending a response consumes it.
#[must_use]
pub struct RequestPermit {
    pub(crate) generation: Generation,
    pub(crate) id: RequestId,
    pub(crate) operation: ProviderOperation,
    admission: RequestAdmission,
}

impl RequestPermit {
    pub(crate) fn belongs_to(&self, slots: &Arc<Semaphore>) -> bool {
        Arc::ptr_eq(self.admission.permit.semaphore(), slots)
    }
}

impl<T> RequestSender<T> {
    pub(crate) fn slots(&self) -> &Arc<Semaphore> {
        &self.slots
    }
}

impl AdmittedRequest<HostFrame> {
    /// Use on the provider side after accepting the request's generation and
    /// ID. The connection owner rejects repeated IDs before queueing.
    pub fn into_provider_request(self) -> io::Result<(ProviderRequest, RequestPermit)> {
        let HostFrame::Request {
            generation,
            id,
            request,
        } = self.request
        else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a terminal provider request",
            ));
        };
        let permit = RequestPermit {
            generation,
            id,
            operation: request.operation(),
            admission: self.admission,
        };
        Ok((request, permit))
    }
}

impl<T> Clone for RequestSender<T> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            slots: Arc::clone(&self.slots),
        }
    }
}

impl<T> RequestSender<T> {
    /// Wait for admission before enqueueing. Cancellation at this point does
    /// not submit the request. Receiver closure wakes waiting reservations.
    pub async fn reserve(&self) -> io::Result<RequestReservation<T>> {
        let permit = Arc::clone(&self.slots)
            .acquire_owned()
            .await
            .map_err(|_| closed())?;
        Ok(self.reservation(permit))
    }

    /// Reserve without waiting. A worker reading peer frames can treat overflow
    /// as a protocol failure and keep the reader out of the admission wait path.
    pub fn try_reserve(&self) -> io::Result<RequestReservation<T>> {
        let permit = Arc::clone(&self.slots)
            .try_acquire_owned()
            .map_err(|error| match error {
                TryAcquireError::Closed => closed(),
                TryAcquireError::NoPermits => io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "terminal provider request limit reached",
                ),
            })?;
        Ok(self.reservation(permit))
    }

    fn reservation(&self, permit: OwnedSemaphorePermit) -> RequestReservation<T> {
        RequestReservation {
            sender: self.sender.clone(),
            admission: RequestAdmission { permit },
        }
    }
}

impl<T> RequestReservation<T> {
    /// Transfer the credit to the queued request. Failure drops the credit and
    /// leaves the request unsubmitted.
    pub fn enqueue(self, request: T) -> io::Result<()> {
        self.sender
            .send(AdmittedRequest {
                request,
                admission: self.admission,
            })
            .map_err(|_| closed())
    }
}

impl<T> RequestReceiver<T> {
    /// Receive admitted work. Keep the returned credit with the pending request
    /// through response delivery, or through failure settlement on connection EOF.
    pub async fn recv(&mut self) -> Option<AdmittedRequest<T>> {
        self.receiver.recv().await
    }

    /// Stop new admission. The owner may still drain already queued work.
    pub fn close(&mut self) {
        self.receiver.close();
        self.slots.close();
    }
}

impl<T> Drop for RequestReceiver<T> {
    fn drop(&mut self) {
        self.close();
        // The channel receiver drops any queued credits. Credits already handed
        // to workers remain owned by those workers until they settle or exit.
    }
}

fn closed() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "terminal provider request receiver closed",
    )
}
