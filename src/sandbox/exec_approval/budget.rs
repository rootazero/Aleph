//! Charge preparation to the command except while Core awaits a human reply.
use crate::sync_primitives::Arc;
use std::{
    cell::RefCell,
    future::{poll_fn, Future},
    sync::OnceLock,
    task::Poll,
    time::Duration,
};
use tokio::time::Instant;

// The manager stamps the same generation that protects pending-entry removal.
// Delayed polling after delivery must never buy extra execution time.
pub(crate) type ReplyTime = OnceLock<(Instant, Option<crate::exec::ApprovalDecisionType>)>;

enum Phase {
    Delivery,
    Human(Option<Instant>),
}

struct Clock {
    start: Instant,
    end: Instant,
    waiting: Vec<(Arc<ReplyTime>, Phase)>,
}

tokio::task_local! {
    static CLOCK: RefCell<Clock>;
}

pub(crate) fn deadline() -> Option<Instant> {
    CLOCK.try_with(|cell| cell.borrow().end).ok()
}

pub(crate) fn expired() -> bool {
    expired_elapsed().is_some()
}

pub(in crate::sandbox) fn expired_elapsed() -> Option<Duration> {
    CLOCK
        .try_with(|cell| {
            let clock = cell.borrow();
            let now = Instant::now();
            (now >= clock.end).then(|| now - clock.start)
        })
        .ok()
        .flatten()
}

pub(crate) async fn wait_for_reply<T>(
    generation: &Arc<ReplyTime>,
    expires: Option<Instant>,
    reply: impl Future<Output = T>,
) -> T {
    track_reply(generation, Phase::Human(expires), reply).await
}

// A mirror may already be answerable while notification I/O is still charged.
pub(crate) async fn during_delivery<T>(
    generation: &Arc<ReplyTime>,
    action: impl Future<Output = T>,
) -> T {
    track_reply(generation, Phase::Delivery, action).await
}

async fn track_reply<T>(
    generation: &Arc<ReplyTime>,
    phase: Phase,
    reply: impl Future<Output = T>,
) -> T {
    struct Waiting<'a>(&'a Arc<ReplyTime>);
    impl Drop for Waiting<'_> {
        fn drop(&mut self) {
            let _ = CLOCK.try_with(|cell| {
                cell.borrow_mut()
                    .waiting
                    .retain(|(id, _)| !Arc::ptr_eq(id, self.0));
            });
        }
    }
    let _waiting = CLOCK
        .try_with(|cell| {
            cell.borrow_mut().waiting.push((generation.clone(), phase));
            Waiting(generation)
        })
        .ok();
    reply.await
}

#[derive(Debug, PartialEq)]
pub(crate) enum Failure {
    Timeout(Duration),
    Overflow,
}

impl Clock {
    fn resume(&mut self, since: Instant) -> Result<(), Failure> {
        let now = Instant::now();
        // Overlapping waits exclude their union, never the sum. A reply
        // already in the queue when delivery finished excludes nothing.
        let until = self
            .waiting
            .iter()
            .filter_map(|(reply, phase)| {
                let Phase::Human(expiry) = phase else {
                    return None;
                };
                Some(
                    reply
                        .get()
                        .map(|&(when, _)| when)
                        .unwrap_or(now)
                        .min(expiry.unwrap_or(now))
                        .min(now),
                )
            })
            .max()
            .unwrap_or(since);
        let wait = until.saturating_duration_since(since);
        self.end = self.end.checked_add(wait).ok_or(Failure::Overflow)?;
        self.start = self.start.checked_add(wait).ok_or(Failure::Overflow)?;
        Ok(())
    }
}

pub(crate) async fn measure<T>(
    start: Instant,
    end: Instant,
    action: impl Future<Output = T>,
) -> Result<(T, Instant, Instant), Failure> {
    let clock = RefCell::new(Clock {
        start,
        end,
        waiting: Vec::new(),
    });
    CLOCK
        .scope(clock, async move {
            let mut parked = None;
            let timer = tokio::time::sleep_until(end);
            tokio::pin!(action, timer);
            poll_fn(|cx| {
                if let Some(since) = parked.take() {
                    CLOCK.with(|cell| cell.borrow_mut().resume(since))?;
                }
                let result = if expired() {
                    Poll::Pending
                } else {
                    action.as_mut().poll(cx)
                };
                let (start, end, human) = CLOCK.with(|cell| {
                    let clock = cell.borrow();
                    if result.is_pending() && !clock.waiting.is_empty() {
                        parked = Some(Instant::now());
                    }
                    let human = clock
                        .waiting
                        .iter()
                        .any(|(_, phase)| matches!(phase, Phase::Human(_)));
                    (clock.start, clock.end, human)
                });
                if result.is_pending() && !human {
                    if timer.deadline() != end {
                        timer.as_mut().reset(end);
                    }
                    // The timer only schedules a wake. Use the same absolute
                    // deadline for entry, completion and timer races.
                    let _ = timer.as_mut().poll(cx);
                }
                let now = Instant::now();
                if now < end {
                    return result.map(|output| Ok((output, start, end)));
                }
                // Check the *current* registration after observing expiry.
                // A delivery gets one poll to serialize withdrawal with the
                // manager and consume any decision committed under its lock.
                // All publication and dispatch checks remain expired.
                if result.is_pending()
                    && CLOCK.with(|cell| {
                        cell.borrow().waiting.iter().any(|(reply, phase)| {
                            matches!(phase, Phase::Delivery) || reply.get().is_some()
                        })
                    })
                {
                    let _ = action.as_mut().poll(cx);
                }
                Poll::Ready(Err(Failure::Timeout(start.elapsed())))
            })
            .await
        })
        .await
}

#[cfg(test)]
mod tests;
