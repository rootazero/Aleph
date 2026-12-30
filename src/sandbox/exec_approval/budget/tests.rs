use super::*;
use std::future::pending;
use tokio::time::{advance, sleep};
const SECOND: Duration = Duration::from_secs(1);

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
        advance(SECOND).await;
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
        advance(SECOND).await;
        human_reply(pending::<()>()).await;
    })
    .await
    .unwrap_err();
    assert_eq!(elapsed, Failure::Timeout(SECOND));
}
