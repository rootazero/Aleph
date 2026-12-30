//! Charge preparation to the command except while Core awaits a human reply.
use std::{
    cell::Cell,
    future::{poll_fn, Future},
    task::Poll,
    time::Duration,
};
use tokio::time::Instant;

#[derive(Clone, Copy)]
struct Clock {
    start: Instant,
    end: Instant,
    replies: usize,
}

tokio::task_local! {
    static CLOCK: Cell<Clock>;
}

pub(crate) fn expired() -> bool {
    expired_elapsed().is_some()
}

pub(in crate::sandbox) fn expired_elapsed() -> Option<Duration> {
    let clock = CLOCK.try_with(Cell::get).ok()?;
    let now = Instant::now();
    (now >= clock.end).then(|| now - clock.start)
}

// A registration is not enough. Only a pending receiver, after delivery,
// can suspend the budget. Drop disarms it even on a losing select branch.
pub(crate) async fn human_reply<T>(reply: impl Future<Output = T>) -> T {
    struct Waiting;
    impl Drop for Waiting {
        fn drop(&mut self) {
            let _ = CLOCK.try_with(|cell| {
                let mut clock = cell.get();
                clock.replies -= 1;
                cell.set(clock);
            });
        }
    }
    let _waiting = CLOCK
        .try_with(|cell| {
            let mut clock = cell.get();
            clock.replies += 1;
            cell.set(clock);
            Waiting
        })
        .ok();
    reply.await
}

#[derive(Debug, PartialEq)]
pub(crate) enum Failure {
    Timeout(Duration),
    Overflow,
}

pub(crate) async fn measure<T>(
    start: Instant,
    end: Instant,
    action: impl Future<Output = T>,
) -> Result<(T, Instant, Instant), Failure> {
    let clock = Cell::new(Clock {
        start,
        end,
        replies: 0,
    });
    CLOCK
        .scope(clock, async move {
            let mut parked = None::<Instant>;
            let timer = tokio::time::sleep_until(end);
            tokio::pin!(action, timer);
            poll_fn(|cx| {
                // Never exclude time spent inside poll, including reminder work,
                // synchronous setup and the harvest of an already queued reply.
                if let Some(since) = parked.take() {
                    let wait = since.elapsed();
                    let mut clock = CLOCK.with(Cell::get);
                    clock.end = clock.end.checked_add(wait).ok_or(Failure::Overflow)?;
                    clock.start = clock.start.checked_add(wait).ok_or(Failure::Overflow)?;
                    CLOCK.with(|cell| cell.set(clock));
                    timer.as_mut().reset(clock.end);
                }
                let result = if expired() {
                    Poll::Pending
                } else {
                    action.as_mut().poll(cx)
                };
                let clock = CLOCK.with(Cell::get);
                let now = Instant::now();
                if now >= clock.end {
                    return Poll::Ready(Err(Failure::Timeout(now - clock.start)));
                }
                if result.is_pending() {
                    if clock.replies != 0 {
                        parked = Some(now);
                    } else if timer.as_mut().poll(cx).is_ready() {
                        return Poll::Ready(Err(Failure::Timeout(now - clock.start)));
                    }
                }
                result.map(|output| Ok((output, clock.start, clock.end)))
            })
            .await
        })
        .await
}

#[cfg(test)]
mod tests;
