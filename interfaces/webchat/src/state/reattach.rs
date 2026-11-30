//! Recover the running set and local run routes after an authorized handshake.
//!
//! The snapshot and live notifications share a Gateway sequence within the
//! connection epoch. Legacy snapshots can be applied when no newer set was
//! accepted during the request. A crossed request uses the same bounded retry
//! budget as an RPC failure. Recovery settles and follows runs using the set
//! that the Panel actually accepted.

use aleph_protocol::metrics::RunConcurrencyMetrics;

use crate::api::system::SystemApi;
use crate::components::chat_sidebar::{hydrate_and_follow, HistoryLoadOutcome, HistorySelection};
use crate::context::DashboardState;
use crate::i18n::Locale;
use crate::state::layout::WorkspaceState;
use crate::state::sessions::SessionMap;
use crate::views::chat::ChatState;
use leptos::prelude::*;
use std::collections::HashSet;

/// One initial probe followed by at most two retries.
pub(crate) const REATTACH_BACKOFF: [std::time::Duration; 2] = [
    std::time::Duration::from_millis(200),
    std::time::Duration::from_millis(600),
];

/// Repair the running set and routes for the epoch that scheduled recovery.
pub async fn reattach_after_connect(
    dash: DashboardState,
    chat: ChatState,
    sessions: SessionMap,
    workspace: Option<WorkspaceState>,
    locale: Locale,
    epoch: u64,
) {
    let selection = HistorySelection::capture(dash, chat, sessions, Some(epoch));
    if reconcile_running_with_sleep(
        dash,
        chat,
        sessions,
        epoch,
        || SystemApi::run_concurrency_at_epoch(&dash, epoch),
        gloo_timers::future::sleep,
    )
    .await
    .is_none()
        || !selection.is_current(dash, chat, sessions)
    {
        return;
    }

    let complete = if selection.key.is_some() {
        if !dash.await_chat_stream(epoch).await {
            return;
        }
        matches!(
            hydrate_and_follow(dash, chat, workspace, sessions, selection, locale).await,
            HistoryLoadOutcome::Applied(_)
        )
    } else {
        true
    };
    if complete && dash.current_connection_epoch() == Some(epoch) {
        chat.pending_reattach.set(false);
    }
}

async fn reconcile_running_with_sleep<F, Fut, S, Sf>(
    dash: DashboardState,
    chat: ChatState,
    sessions: SessionMap,
    epoch: u64,
    mut probe: F,
    sleep: S,
) -> Option<HashSet<String>>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<RunConcurrencyMetrics, String>>,
    S: FnMut(std::time::Duration) -> Sf,
    Sf: std::future::Future<Output = ()>,
{
    let is_current = move || dash.current_connection_epoch() == Some(epoch);
    if !is_current() {
        return None;
    }
    sessions.begin_running_epoch(epoch);

    let outcome = probe_with_backoff_with_sleep(
        || {
            let request = is_current().then(|| (sessions.running_sequence(), probe()));
            async move {
                // Stop the retry loop when this recovery's connection is gone.
                let Some((sequence_before_request, request)) = request else {
                    return Ok(None);
                };
                let snapshot = request.await;
                if !is_current() {
                    return Ok(None);
                }
                let snapshot = snapshot?;
                sessions
                    .merge_running_snapshot(
                        snapshot.running_seq,
                        snapshot.running_sessions.into_iter().collect(),
                        sequence_before_request,
                    )
                    .map(Some)
                    .ok_or_else(|| {
                        "running-set event crossed an unversioned snapshot request".to_string()
                    })
            }
        },
        sleep,
    )
    .await;
    if !is_current() {
        return None;
    }
    let live = match outcome {
        Ok(Some(set)) => set,
        Ok(None) => return None,
        Err(e) => {
            leptos::logging::warn!("reattach: run_concurrency probe failed after retries: {e}");
            return None;
        }
    };

    // The terminal outcome is unknown. Release routes the Gateway no longer
    // reports as running without inventing a completion or failure.
    for (run_id, conv) in sessions.settle_runs_absent_from(&live) {
        if let Some(target) = sessions.chat_for(conv, chat) {
            target.settle_abandoned_run(&run_id);
        }
    }

    Some(live)
}

/// Use injected sleep so the bounded retry can be exercised on the native host.
pub(crate) async fn probe_with_backoff_with_sleep<F, Fut, S, Sf, T>(
    probe: F,
    mut sleep: S,
) -> Result<T, String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
    S: FnMut(std::time::Duration) -> Sf,
    Sf: std::future::Future<Output = ()>,
{
    let mut probe = probe;
    let mut last_err: Option<String> = None;
    for attempt in 0..=REATTACH_BACKOFF.len() {
        match probe().await {
            Ok(set) => {
                if attempt > 0 {
                    leptos::logging::log!("reattach: probe succeeded on retry {attempt}");
                }
                return Ok(set);
            }
            Err(e) => {
                last_err = Some(e);
                // Only sleep if another attempt is coming — sleep-then-return
                // is the kind of needless 600ms pause a user feels.
                if let Some(delay) = REATTACH_BACKOFF.get(attempt) {
                    sleep(*delay).await;
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| "reattach: probe failed with no error".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three attempts total is the contract the backoff array encodes: any
    /// change here is a change to the user-visible "how long before I give up
    /// and surface an error" number. A test catches the silent widening where
    /// someone adds a third retry value to the array but forgets to count it.
    #[test]
    fn backoff_encodes_three_total_attempts() {
        // Initial attempt + REATTACH_BACKOFF.len() retries = 3.
        assert_eq!(
            REATTACH_BACKOFF.len() + 1,
            3,
            "T2.6 contract: 1 initial + 2 retries = 3 attempts total"
        );
    }

    /// The backoff schedule is fixed (200ms / 600ms is the T2.6 choice —
    /// initial + two retries, three attempts total). Pinning the values guards
    /// against the "let's just halve it, no one will notice" edit that drops a
    /// probe before a slow restart can answer.
    #[test]
    fn backoff_values_match_design() {
        assert_eq!(REATTACH_BACKOFF[0], std::time::Duration::from_millis(200));
        assert_eq!(REATTACH_BACKOFF[1], std::time::Duration::from_millis(600));
    }

    /// Real retry path: a closure-based mock that returns `Err` on the first
    /// two attempts and `Ok` on the third must produce `Ok` and the mock
    /// must have been called exactly three times (1 initial + 2 retries).
    ///
    /// This is the test the reviewer's REQUEST-CHANGES call flagged as missing:
    /// none of the source-pattern guards above would catch a regression that
    /// silently dropped the retry (e.g. `if let Ok(_) = probe().await { return; }`
    /// with no `Err` arm), because the source patterns only prove the loop
    /// body still LOOKS right. This test proves the loop body BEHAVES right.
    ///
    /// Uses an injected sleep so the same retry loop runs on the native host.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn probe_with_backoff_recovers_after_transient_failures() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_for_closure = Arc::clone(&attempts);

        let result = futures::executor::block_on(probe_with_backoff_with_sleep(
            move || {
                let attempts = Arc::clone(&attempts_for_closure);
                async move {
                    let n = attempts.fetch_add(1, Ordering::SeqCst);
                    if n < 2 {
                        Err(format!("simulated transient failure #{n}"))
                    } else {
                        let mut ok = std::collections::HashSet::new();
                        ok.insert("agent:main:main:s1".to_string());
                        Ok(ok)
                    }
                }
            },
            |_d| async move {},
        ));

        let calls = attempts.load(Ordering::SeqCst);
        assert_eq!(calls, 3, "1 initial + 2 retries = 3 attempts total");
        let set = result.expect("probe should succeed after two transient failures");
        assert_eq!(set.len(), 1);
        assert!(set.contains("agent:main:main:s1"));
    }

    /// Exhaustion path: when every attempt fails, `probe_with_backoff_with_sleep`
    /// returns `Err` carrying the LAST error message (not the first — the most
    /// recent error is the most informative). A regression that returned the
    /// first error would mislead a future reader chasing a transient that
    /// already cleared itself.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn probe_with_backoff_returns_last_error_on_exhaustion() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_for_closure = Arc::clone(&attempts);

        let result = futures::executor::block_on(probe_with_backoff_with_sleep(
            move || {
                let attempts = Arc::clone(&attempts_for_closure);
                async move {
                    let n = attempts.fetch_add(1, Ordering::SeqCst);
                    Err::<std::collections::HashSet<String>, _>(format!("simulated failure #{n}"))
                }
            },
            |_d| async move {},
        ));

        let calls = attempts.load(Ordering::SeqCst);
        assert_eq!(
            calls, 3,
            "exhaustion must have tried every attempt (1 + REATTACH_BACKOFF.len())"
        );
        let err = result.expect_err("probe should exhaust after 3 failed attempts");
        assert_eq!(
            err, "simulated failure #2",
            "exhaustion must surface the LAST error, not the first"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    mod reconciliation {
        use super::*;
        use crate::api::native_credentials::{AttemptClock, AttemptReceipt};
        use crate::app::subscribe_running_set;
        use crate::context::dispatch_received_notification;
        use futures::{channel::oneshot, executor::block_on, FutureExt};
        use std::cell::RefCell;
        use std::future::ready;
        use std::sync::Arc;

        const URL: &str = "ws://127.0.0.1:18790/ws";
        const LIVE: &str = "agent:main:main:live";
        const OBSOLETE: &str = "agent:main:main:obsolete";

        fn set_event(
            dash: DashboardState,
            receipt: &Option<AttemptReceipt>,
            seq: u64,
            key: &str,
        ) -> bool {
            dispatch_received_notification(
                dash,
                receipt,
                URL,
                &serde_json::json!({
                    "method": "stream.running_set_changed",
                    "params": { "seq": seq, "running": [key] },
                }),
            )
        }

        fn snapshot(seq: Option<u64>, key: &str) -> RunConcurrencyMetrics {
            RunConcurrencyMetrics {
                running_seq: seq,
                running_sessions: vec![key.to_owned()],
                ..Default::default()
            }
        }

        fn setup() -> (DashboardState, ChatState, SessionMap) {
            let dash = DashboardState::new();
            dash.gateway_url.set(URL.to_owned());
            dash.connection_epoch.set(1);
            dash.is_connected.set(true);
            let chat = ChatState::new();
            let sessions = SessionMap::new();
            subscribe_running_set(dash, sessions);
            let obsolete = sessions.adopt_session(chat, "main", OBSOLETE, || "Obsolete".into());
            sessions.bind_run("obsolete-run", obsolete, Some(OBSOLETE));
            let live = sessions.adopt_session(chat, "main", LIVE, || "Live".into());
            sessions.bind_run("live-run", live, Some(LIVE));
            (dash, chat, sessions)
        }

        fn assert_live_set_and_routes(sessions: SessionMap) {
            assert!(sessions.is_running_session_key(LIVE), "live indicator");
            assert!(
                !sessions.is_running_session_key(OBSOLETE),
                "obsolete indicator"
            );
            assert!(
                sessions.route_lookup("live-run").is_some(),
                "keep live route"
            );
            assert_eq!(
                sessions.route_lookup("obsolete-run"),
                None,
                "settle obsolete route"
            );
        }

        #[test]
        fn reattach_uses_the_newest_running_set_for_indicators_and_routes() {
            for (other_seq, needs_rejoin) in [(8, false), (9, false), (8, true), (9, true)] {
                let owner = Owner::new();
                owner.with(|| {
                    let (dash, chat, sessions) = setup();
                    let receipt = AttemptClock::begin(&Arc::new(AttemptClock::default()));
                    if needs_rejoin {
                        sessions.settle_run("live-run");
                    }
                    let (reply_tx, reply_rx) = oneshot::channel();
                    let mut reply_rx = Some(reply_rx);
                    let recover = reconcile_running_with_sleep(
                        dash,
                        chat,
                        sessions,
                        1,
                        || {
                            let response = reply_rx.take().unwrap();
                            async move { response.await.unwrap() }
                        },
                        |_| ready(()),
                    );
                    futures::pin_mut!(recover);
                    assert!(recover.as_mut().now_or_never().is_none());
                    assert!(set_event(dash, &receipt, 9, LIVE));
                    reply_tx
                        .send(Ok(snapshot(Some(other_seq), OBSOLETE)))
                        .unwrap();
                    let target = block_on(recover);
                    if needs_rejoin {
                        assert!(sessions.is_running_session_key(LIVE));
                        assert!(!sessions.is_running_session_key(OBSOLETE));
                        assert_eq!(sessions.route_lookup("obsolete-run"), None);
                        assert_eq!(target, Some([LIVE.to_owned()].into()));
                    } else {
                        assert_live_set_and_routes(sessions);
                        assert_eq!(target, Some([LIVE.to_owned()].into()));
                    }
                });
                owner.cleanup();
            }

            for other_seq in [8, 9] {
                let owner = Owner::new();
                owner.with(|| {
                    let (dash, chat, sessions) = setup();
                    let receipt = AttemptClock::begin(&Arc::new(AttemptClock::default()));
                    // A live conversation without a route must request a rejoin.
                    sessions.settle_run("live-run");
                    let target = block_on(reconcile_running_with_sleep(
                        dash,
                        chat,
                        sessions,
                        1,
                        || ready(Ok(snapshot(Some(9), LIVE))),
                        |_| ready(()),
                    ));
                    assert_eq!(target, Some([LIVE.to_owned()].into()));
                    assert!(set_event(dash, &receipt, other_seq, OBSOLETE));
                    assert!(
                        sessions.is_running_session_key(LIVE),
                        "snapshot keeps the live indicator"
                    );
                    assert!(
                        !sessions.is_running_session_key(OBSOLETE),
                        "stale event cannot light this indicator"
                    );
                    assert_eq!(sessions.route_lookup("obsolete-run"), None);
                });
                owner.cleanup();
            }
        }

        #[test]
        fn reattach_rejects_stale_ingress_and_late_snapshots_across_epochs() {
            let owner = Owner::new();
            owner.with(|| {
                let (dash, chat, sessions) = setup();
                let clock = Arc::new(AttemptClock::default());
                let old_receipt = AttemptClock::begin(&clock);
                let (reply_tx, reply_rx) = oneshot::channel();
                let mut reply_rx = Some(reply_rx);
                let recover = reconcile_running_with_sleep(
                    dash,
                    chat,
                    sessions,
                    1,
                    || {
                        let response = reply_rx.take().unwrap();
                        async move { response.await.unwrap() }
                    },
                    |_| ready(()),
                );
                futures::pin_mut!(recover);
                assert!(recover.as_mut().now_or_never().is_none());
                assert!(set_event(dash, &old_receipt, 42, OBSOLETE));
                assert!(sessions.is_running_session_key(OBSOLETE));

                let new_receipt = AttemptClock::begin(&clock);
                dash.is_connected.set(false);
                assert!(!set_event(dash, &new_receipt, 99, LIVE));
                dash.connection_epoch.set(2);
                dash.is_connected.set(true);
                assert!(
                    sessions.is_running_session_key(OBSOLETE),
                    "keep the prior dot until an update"
                );
                assert!(set_event(dash, &new_receipt, 0, LIVE));
                assert!(!set_event(dash, &old_receipt, 99, OBSOLETE));
                assert!(
                    sessions.is_running_session_key(LIVE),
                    "a restarted Gateway can start at zero"
                );
                chat.pending_reattach.set(true);
                reply_tx.send(Ok(snapshot(Some(100), OBSOLETE))).unwrap();
                assert_eq!(block_on(recover), None, "no route decision for an old RPC");
                assert!(chat.pending_reattach.get_untracked());
                assert!(sessions.is_running_session_key(LIVE));
                assert!(
                    sessions.route_lookup("obsolete-run").is_some(),
                    "old RPC did not settle tracking"
                );

                let target = block_on(reconcile_running_with_sleep(
                    dash,
                    chat,
                    sessions,
                    2,
                    || ready(Ok(snapshot(Some(0), OBSOLETE))),
                    |_| ready(()),
                ));
                assert_eq!(target, Some([LIVE.to_owned()].into()));
                assert_live_set_and_routes(sessions);
            });
            owner.cleanup();
        }

        #[test]
        fn unversioned_reattach_retries_when_running_event_crosses_request() {
            for exhaust in [false, true] {
                let owner = Owner::new();
                owner.with(|| {
                    let (dash, chat, sessions) = setup();
                    let receipt = AttemptClock::begin(&Arc::new(AttemptClock::default()));
                    chat.pending_reattach.set(true);
                    let mut attempts = 0;
                    let delays = RefCell::new(Vec::new());
                    let target = block_on(reconcile_running_with_sleep(
                        dash,
                        chat,
                        sessions,
                        1,
                        || {
                            attempts += 1;
                            let attempt = attempts;
                            let receipt = receipt.clone();
                            let (tx, mut rx) = oneshot::channel();
                            let mut tx = Some(tx);
                            std::future::poll_fn(move |cx| match rx.poll_unpin(cx) {
                                std::task::Poll::Pending => {
                                    let tx = tx.take().expect("probe entered its pending exchange");
                                    let key = if attempt == 1 || exhaust {
                                        assert!(set_event(dash, &receipt, attempt, LIVE));
                                        OBSOLETE
                                    } else {
                                        assert!(set_event(dash, &receipt, 1, OBSOLETE));
                                        LIVE
                                    };
                                    tx.send(snapshot(None, key)).unwrap();
                                    std::task::Poll::Pending
                                }
                                std::task::Poll::Ready(reply) => {
                                    std::task::Poll::Ready(Ok(reply.unwrap()))
                                }
                            })
                        },
                        |delay| {
                            delays.borrow_mut().push(delay);
                            ready(())
                        },
                    ));
                    assert_eq!(attempts, if exhaust { 3 } else { 2 });
                    assert_eq!(
                        delays.into_inner(),
                        REATTACH_BACKOFF[..(attempts - 1) as usize]
                    );
                    assert_eq!(target, (!exhaust).then(|| [LIVE.to_owned()].into()));
                    assert!(chat.pending_reattach.get_untracked());
                    if exhaust {
                        assert!(sessions.is_running_session_key(LIVE));
                        assert!(sessions.route_lookup("live-run").is_some());
                        assert!(
                            sessions.route_lookup("obsolete-run").is_some(),
                            "exhaustion keeps local tracking"
                        );
                    } else {
                        assert_live_set_and_routes(sessions);
                    }
                });
                owner.cleanup();
            }
        }
    }
}
