use super::*;
use std::future::pending;
use tokio::time::{advance, sleep};
const SECOND: Duration = Duration::from_secs(1);

async fn human_reply<T>(reply: impl Future<Output = T>) -> T {
    wait_for_reply(&Arc::new(ReplyTime::new()), None, reply).await
}

#[tokio::test(start_paused = true)]
async fn queued_reply_or_expiry_ends_free_time_before_the_next_poll() {
    for answered in [true, false] {
        let start = Instant::now();
        let stamp = Arc::new(ReplyTime::new());
        let wait = wait_for_reply(&stamp, Some(start + SECOND * 3), pending::<()>());
        let mut call = std::pin::pin!(measure(start, start + SECOND, wait));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(call.as_mut().poll(&mut cx).is_pending());
        advance(SECOND * 2).await;
        if answered {
            stamp.set((Instant::now(), None)).unwrap();
        }
        advance(SECOND * 3).await;
        let elapsed = if answered { SECOND * 3 } else { SECOND * 2 };
        assert_eq!(
            call.as_mut().poll(&mut cx),
            Poll::Ready(Err(Failure::Timeout(elapsed)))
        );
    }
}

#[tokio::test(start_paused = true)]
async fn queued_answer_is_consumed_even_when_no_execution_budget_remains() {
    let start = Instant::now();
    let stamp = Arc::new(ReplyTime::new());
    let (tx, rx) = tokio::sync::oneshot::channel();
    let consumed = std::cell::Cell::new(false);
    let mut call = std::pin::pin!(measure(start, start + SECOND, async {
        wait_for_reply(&stamp, None, rx).await.unwrap();
        consumed.set(true);
        assert!(expired());
    }));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(call.as_mut().poll(&mut cx).is_pending());
    advance(SECOND * 2).await;
    stamp.set((Instant::now(), None)).unwrap();
    tx.send(()).unwrap();
    advance(SECOND * 2).await;
    assert_eq!(
        call.as_mut().poll(&mut cx),
        Poll::Ready(Err(Failure::Timeout(SECOND * 2)))
    );
    assert!(consumed.get());
}

#[tokio::test(start_paused = true)]
async fn a_previous_answer_cannot_consume_the_next_cards_final_poll() {
    let first = Arc::new(ReplyTime::new());
    let second = Arc::new(ReplyTime::new());
    let start = Instant::now();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let polls = std::cell::Cell::new(0);
    let mut call = std::pin::pin!(measure(start, start + SECOND, async {
        wait_for_reply(&first, None, rx).await.unwrap();
        during_delivery(
            &second,
            poll_fn::<(), _>(|cx| {
                if polls.get() == 0 {
                    second.set((Instant::now(), None)).unwrap();
                    let _ = std::pin::pin!(advance(SECOND)).as_mut().poll(cx);
                }
                polls.set(polls.get() + 1);
                Poll::Pending
            }),
        )
        .await
    }));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(call.as_mut().poll(&mut cx).is_pending());
    advance(SECOND).await;
    first.set((Instant::now(), None)).unwrap();
    tx.send(()).unwrap();
    assert_eq!(call.await.unwrap_err(), Failure::Timeout(SECOND));
    assert_eq!(polls.get(), 2);
}

#[tokio::test(start_paused = true)]
async fn answer_accepted_during_last_delivery_poll_gets_exactly_one_drain() {
    let start = Instant::now();
    let stamp = Arc::new(ReplyTime::new());
    let polls = std::cell::Cell::new(0);
    let delivery = poll_fn::<(), _>(|_| {
        if polls.get() == 0 {
            stamp.set((Instant::now(), None)).unwrap();
            let _ = std::pin::pin!(advance(SECOND))
                .as_mut()
                .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
        }
        polls.set(polls.get() + 1);
        Poll::Pending
    });
    let result = measure(start, start + SECOND, during_delivery(&stamp, delivery)).await;
    assert_eq!(result.unwrap_err(), Failure::Timeout(SECOND));
    assert_eq!(polls.get(), 2);
}

#[tokio::test(start_paused = true)]
async fn pending_delivery_can_serialize_with_a_resolver_at_expiry() {
    let start = Instant::now();
    let stamp = Arc::new(ReplyTime::new());
    let checked = std::cell::Cell::new(false);
    let transport = poll_fn::<(), _>(|_| {
        if expired() {
            // The manager's lock, not a lock-free peek, decides this race.
            checked.set(true);
            let _ = std::pin::pin!(advance(SECOND))
                .as_mut()
                .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
            return Poll::Ready(());
        }
        Poll::Pending
    });
    let result = measure(start, start + SECOND, during_delivery(&stamp, transport)).await;
    assert!(checked.get());
    assert_eq!(result.unwrap_err(), Failure::Timeout(start.elapsed()));
    assert!(start.elapsed() >= SECOND * 2);
}

#[tokio::test(start_paused = true)]
async fn delivery_observes_the_reply_without_pausing_the_timer() {
    let stamp = Arc::new(ReplyTime::new());
    let start = Instant::now();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let consumed = std::cell::Cell::new(false);
    let mut call = std::pin::pin!(measure(start, start + SECOND, async {
        during_delivery(&stamp, rx).await.unwrap();
        consumed.set(true);
    }));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(call.as_mut().poll(&mut cx).is_pending());
    advance(SECOND / 2).await;
    stamp.set((Instant::now(), None)).unwrap();
    tx.send(()).unwrap();
    advance(SECOND).await;
    assert_eq!(
        call.as_mut().poll(&mut cx),
        Poll::Ready(Err(Failure::Timeout(SECOND + SECOND / 2)))
    );
    assert!(consumed.get());

    let start = Instant::now();
    let stamp = Arc::new(ReplyTime::new());
    let request = measure(
        start,
        start + SECOND,
        during_delivery(&stamp, pending::<()>()),
    );
    assert!(matches!(
        tokio::time::timeout(SECOND * 2, request).await,
        Ok(Err(Failure::Timeout(_)))
    ));
}

#[tokio::test(start_paused = true)]
async fn extending_a_maximal_deadline_fails_closed() {
    let start = Instant::now();
    let (mut low, mut high) = (0_u64, u64::MAX);
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        if start.checked_add(Duration::from_secs(mid)).is_some() {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let end = start + Duration::from_secs(low);
    let result = measure(start, end, human_reply(sleep(SECOND * 2))).await;
    assert_eq!(result.unwrap_err(), Failure::Overflow);
}

#[tokio::test(start_paused = true)]
async fn ready_or_discarded_reply_does_not_suspend_other_work() {
    let start = Instant::now();
    let elapsed = measure(start, start + SECOND, async {
        human_reply(std::future::ready(())).await;
        tokio::select! {
            biased;
            _ = human_reply(pending::<()>()) => unreachable!(),
            _ = std::future::ready(()) => {}
        }
        pending::<()>().await;
    })
    .await
    .unwrap_err();
    assert_eq!(elapsed, Failure::Timeout(SECOND));
}

#[tokio::test(start_paused = true)]
async fn equal_deadline_does_not_start_or_park() {
    let start = Instant::now();
    let due = measure(start, start, async { panic!("already due") }).await;
    assert_eq!(due.unwrap_err(), Failure::Timeout(Duration::ZERO));
    let due = measure(start, start + SECOND, async {
        // Poll advance only once: cross the boundary without yielding to measure.
        let _ = std::pin::pin!(advance(SECOND))
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
        assert!(expired());
        human_reply(pending::<()>()).await;
    })
    .await;
    assert_eq!(due.unwrap_err(), Failure::Timeout(SECOND));
}

#[tokio::test(start_paused = true)]
async fn only_human_intervals_are_free_and_dropping_resumes() {
    let start = Instant::now();
    let (_, effective, end) = measure(start, start + SECOND, async {
        human_reply(async {
            sleep(SECOND).await;
            human_reply(sleep(SECOND)).await;
        })
        .await;
        tokio::select! {
            biased;
            _ = human_reply(pending::<()>()) => unreachable!(),
            _ = sleep(SECOND) => {}
        }
        advance(SECOND - Duration::from_micros(1)).await;
        assert!(!expired());
    })
    .await
    .unwrap();
    assert_eq!(effective, start + 3 * SECOND);
    assert_eq!(end - Instant::now(), Duration::from_micros(1));
    assert!(!expired());
}

#[tokio::test(start_paused = true)]
async fn independent_commands_keep_distinct_deadlines() {
    let start = Instant::now();
    let (manual, automatic) = tokio::join!(
        measure(start, start + SECOND, human_reply(sleep(3 * SECOND))),
        measure(start, start + SECOND, pending::<()>()),
    );
    assert_eq!(manual.unwrap().1, start + 3 * SECOND);
    assert_eq!(automatic.unwrap_err(), Failure::Timeout(SECOND));
}

#[tokio::test(start_paused = true)]
async fn resume_then_expire_without_a_second_park() {
    let start = Instant::now();
    let elapsed = measure(start, start + SECOND, async {
        human_reply(sleep(SECOND)).await;
        let _ = std::pin::pin!(advance(SECOND))
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
        assert!(expired());
        human_reply(pending::<()>()).await;
    })
    .await
    .unwrap_err();
    assert_eq!(elapsed, Failure::Timeout(SECOND));
}
