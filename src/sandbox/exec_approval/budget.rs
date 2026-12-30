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
    fn resume(&mut self, since: Instant) -> Result<bool, Failure> {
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
        Ok(self.waiting.iter().any(|(reply, _)| reply.get().is_some()))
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
                // A decision already delivered belongs to the card even if
                // scheduling exhausted the command. Allow one poll to consume
                // it. Grant and publication checks still see the expired clock.
                let delivered = match parked.take() {
                    Some(since) => CLOCK.with(|cell| cell.borrow_mut().resume(since))?,
                    None => false,
                };
                if !delivered {
                    if let Some(elapsed) = expired_elapsed() {
                        return Poll::Ready(Err(Failure::Timeout(elapsed)));
                    }
                }
                let result = action.as_mut().poll(cx);
                // A transport can accept a concurrent answer and cross the
                // deadline in the same poll. Drain at most once, outside the
                // RefCell borrow, with all authorization checks still expired.
                if result.is_pending()
                    && !delivered
                    && expired()
                    && CLOCK.with(|cell| {
                        cell.borrow()
                            .waiting
                            .iter()
                            .any(|(reply, _)| reply.get().is_some())
                    })
                {
                    let _ = action.as_mut().poll(cx);
                }
                CLOCK.with(|cell| {
                    let clock = cell.borrow();
                    let now = Instant::now();
                    if now >= clock.end {
                        return Poll::Ready(Err(Failure::Timeout(now - clock.start)));
                    }
                    if result.is_pending() {
                        if !clock.waiting.is_empty() {
                            parked = Some(now);
                        }
                        if !clock
                            .waiting
                            .iter()
                            .any(|(_, phase)| matches!(phase, Phase::Human(_)))
                        {
                            if timer.deadline() != clock.end {
                                timer.as_mut().reset(clock.end);
                            }
                            if timer.as_mut().poll(cx).is_ready() {
                                return Poll::Ready(Err(Failure::Timeout(now - clock.start)));
                            }
                        }
                    }
                    result.map(|output| Ok((output, clock.start, clock.end)))
                })
            })
            .await
        })
        .await
}

#[cfg(test)]
mod tests;
