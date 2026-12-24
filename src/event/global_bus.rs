// Aleph/core/src/event/global_bus.rs
//! Global event bus for cross-agent event aggregation.
//!
//! The `GlobalBus` is ONE bus with many publishers: every producer broadcasts
//! through `GlobalBus::global()` and every subscriber attaches to that same
//! bus with an `EventFilter`, which is what makes cross-agent event
//! subscription and routing possible. There is no per-agent bus to aggregate —
//! the per-instance `EventBus` was removed in the 2026-08 severed-wire audits.
//!
//! **Notification-only boundary:** `GlobalBus` is a low-latency fan-out
//! notification surface. Its callbacks are not authorization, persistence, or
//! recovery state, and missed notifications do not change committed state.
//!
//! # Example
//!
//! ```rust,ignore
//! use alephcore::event::global_bus::GlobalBus;
//! use alephcore::event::filter::EventFilter;
//! use alephcore::event::EventType;
//!
//! // Access the global singleton
//! let bus = GlobalBus::global();
//!
//! // Subscribe to tool events from all agents (async — the canonical entry point)
//! let filter = EventFilter::new(vec![
//!     EventType::ProcessCompleted,
//! ]);
//!
//! let _subscription_id = bus.subscribe_async(filter, |event| {
//!     println!("Received event from agent: {}", event.source_agent_id);
//! }).await;
//! ```

use crate::event::filter::EventFilter;
use crate::event::types::AlephEvent;
use crate::sync_primitives::Arc;
use crate::sync_primitives::{AsyncRwLock, AtomicU64, Ordering};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tokio::sync::broadcast;
use tracing::{debug, trace, warn};

// =============================================================================
// Constants
// =============================================================================

/// Default buffer size for the global broadcast channel
const DEFAULT_BUFFER_SIZE: usize = 1024;

// =============================================================================
// GlobalEvent
// =============================================================================

/// A synchronous restriction. Implementations must not retain the closure.
pub(crate) trait DeliveryGuard: std::any::Any + Send + Sync {
    fn submit(&self, send: Box<dyn FnOnce() + '_>);

    fn panel_shell_queue(&self) -> Option<&Arc<tokio::sync::Mutex<()>>> {
        None
    }

    fn is_panel_submission(&self) -> bool {
        self.panel_shell_queue().is_some()
    }

    fn matches_channel_destination(&self, _channel: &str, _conversation: &str) -> bool {
        false
    }
}

// A serialized restriction survives as an empty object. Only the original
// in-memory event has a live source, so a replay cannot acquire authority.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct LiveDelivery {
    #[serde(skip)]
    source: Option<Arc<dyn DeliveryGuard>>,
}

tokio::task_local! { static PARENT_DELIVERY: LiveDelivery; }

pub(crate) fn with_delivery_guard<T>(commit: impl FnOnce() -> T) -> Option<T> {
    match PARENT_DELIVERY.try_with(Clone::clone) {
        Ok(delivery) => delivery.commit(commit),
        Err(_) => Some(commit()),
    }
}

pub(crate) fn delivery_requires_source() -> bool {
    PARENT_DELIVERY.try_with(|_| ()).is_ok()
}

pub(crate) fn current_delivery() -> Option<LiveDelivery> {
    PARENT_DELIVERY.try_with(Clone::clone).ok()
}

impl LiveDelivery {
    pub(crate) fn new(source: Arc<dyn DeliveryGuard>) -> Self {
        Self {
            source: Some(source),
        }
    }

    pub(crate) fn matches_channel_destination(&self, channel: &str, conversation: &str) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| source.matches_channel_destination(channel, conversation))
    }

    pub(crate) fn source<S: DeliveryGuard>(&self) -> Option<&S> {
        let source: &dyn std::any::Any = self.source.as_deref()?;
        source.downcast_ref()
    }

    // Release the source guard as soon as an adapter parks. Every subsequent
    // poll, including the first poll after a retry, needs fresh authority.
    pub(crate) async fn run<F: std::future::Future>(&self, future: F) -> Option<F::Output> {
        let mut future = std::pin::pin!(future);
        PARENT_DELIVERY
            .scope(
                self.clone(),
                std::future::poll_fn(|cx| match self.commit(|| future.as_mut().poll(cx)) {
                    Some(poll) => poll.map(Some),
                    None => std::task::Poll::Ready(None),
                }),
            )
            .await
    }

    pub(crate) fn commit<T>(&self, commit: impl FnOnce() -> T) -> Option<T> {
        let mut result = None;
        self.source
            .as_ref()?
            .submit(Box::new(|| result = Some(commit())));
        result
    }
}

impl std::fmt::Debug for LiveDelivery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LiveDelivery")
    }
}

/// Global event wrapper for cross-agent event routing.
///
/// Wraps an `AlephEvent` with source tracking metadata to enable
/// cross-agent event filtering and routing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalEvent {
    /// The source agent that emitted this event
    pub source_agent_id: String,
    /// The source session that emitted this event
    pub source_session_id: String,
    /// The actual event payload
    pub event: AlephEvent,
    /// Timestamp when the event was emitted (epoch millis)
    pub timestamp: i64,
    /// Monotonic sequence number for ordering
    pub sequence: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery: Option<LiveDelivery>,
}

impl GlobalEvent {
    /// Create a new `GlobalEvent` with automatic timestamp and sequence.
    pub fn new(
        source_agent_id: impl Into<String>,
        source_session_id: impl Into<String>,
        event: AlephEvent,
        sequence: u64,
    ) -> Self {
        Self {
            source_agent_id: source_agent_id.into(),
            source_session_id: source_session_id.into(),
            event,
            timestamp: chrono::Utc::now().timestamp_millis(),
            sequence,
            delivery: None,
        }
    }

    /// Create a GlobalEvent for testing purposes (with zero sequence).
    #[cfg(test)]
    pub fn for_test(
        source_session_id: impl Into<String>,
        source_agent_id: Option<String>,
        event: AlephEvent,
    ) -> Self {
        Self {
            source_agent_id: source_agent_id.unwrap_or_default(),
            source_session_id: source_session_id.into(),
            event,
            timestamp: chrono::Utc::now().timestamp_millis(),
            sequence: 0,
            delivery: None,
        }
    }

    pub(crate) async fn delivery_scope<F: std::future::Future>(&self, f: F) -> F::Output {
        match &self.delivery {
            Some(source) => PARENT_DELIVERY.scope(source.clone(), f).await,
            None => f.await,
        }
    }

    pub(crate) fn can_deliver(&self) -> bool {
        let Some(delivery) = &self.delivery else {
            return true;
        };
        delivery.commit(|| ()).is_some()
    }
}

// =============================================================================
// SubscriptionId
// =============================================================================

/// Unique identifier for a subscription (newtype for type safety)
///
/// The id is an opaque diagnostic identifier, not a guard. Subscriptions are
/// process-lifetime: dropping the id does not remove the callback.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[must_use = "the SubscriptionId identifies the process-lifetime subscription in diagnostics"]
pub struct SubscriptionId(String);

impl SubscriptionId {
    /// Create a new `SubscriptionId`
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }
}

// NOTE: `as_str` / `into_inner` / `Deref` / `From<String>` / `From<&str>`
// were removed in the 2026-09 severed-wire review — zero callers anywhere in
// the workspace. `Display` is the only accessor left because the tracing
// macros render the id via `%id`.
impl std::fmt::Display for SubscriptionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

// =============================================================================
// Subscription
// =============================================================================

/// A subscription to global events with filtering.
///
/// Private to `global_bus`: no public API exposes a `Subscription` (only
/// [`SubscriptionId`] crosses the module boundary), so the previous
/// `pub`-with-`pub`-fields shape — kept, per its own comment, "until the
/// visibility is tightened in one patch" — is tightened here (2026-09
/// severed-wire review). The struct was also re-exported as
/// `crate::event::Subscription` with zero callers; that re-export is gone.
///
/// `SubscriptionId` is intentionally absent: the HashMap key in
/// [`GlobalBus::subscriptions`] already carries it, and the previous
/// duplicated `id` field cost one clone on every subscribe without owning
/// any behaviour.
struct Subscription {
    filter: EventFilter,
    callback: Arc<dyn Fn(GlobalEvent) + Send + Sync>,
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription")
            .field("filter", &self.filter)
            .field("callback", &"<callback>")
            .finish()
    }
}

// =============================================================================
// GlobalBus
// =============================================================================

/// Global event bus singleton for cross-agent event aggregation.
///
/// One bus, many publishers: every producer broadcasts through
/// [`GlobalBus::global`] and every subscriber attaches to the same bus with
/// an [`EventFilter`]. It uses a broadcast channel internally.
pub struct GlobalBus {
    /// Broadcast sender for global events
    sender: broadcast::Sender<GlobalEvent>,
    /// Active subscriptions indexed by ID
    subscriptions: AsyncRwLock<HashMap<SubscriptionId, Subscription>>,
    /// Monotonic sequence counter
    sequence: AtomicU64,
}

// Singleton instance
static GLOBAL_BUS: std::sync::LazyLock<GlobalBus> = std::sync::LazyLock::new(GlobalBus::new);

impl Default for GlobalBus {
    fn default() -> Self {
        Self::new()
    }
}

impl GlobalBus {
    /// Create a new `GlobalBus` instance.
    ///
    /// Note: For most use cases, prefer `GlobalBus::global()` to access
    /// the singleton instance.
    #[must_use]
    pub fn new() -> Self {
        let (sender, _) = broadcast::channel(DEFAULT_BUFFER_SIZE);
        Self {
            sender,
            subscriptions: AsyncRwLock::new(HashMap::new()),
            sequence: AtomicU64::new(0),
        }
    }

    /// Get the global singleton instance.
    ///
    /// This is the preferred way to access the `GlobalBus`.
    #[must_use]
    pub fn global() -> &'static Self {
        &GLOBAL_BUS
    }

    /// Broadcast an event to all matching subscribers.
    ///
    /// Creates a `GlobalEvent` and notifies all subscribers whose filters
    /// match the event.
    ///
    /// # Callback dispatch contract
    ///
    /// Delivery to a single subscriber is **not ordered**: each matching
    /// callback is dispatched in its own `tokio::spawn`, so two consecutive
    /// broadcasts may reach the same callback out of order. Consumers that
    /// need ordering must sort on [`GlobalEvent::sequence`].
    ///
    /// The same applies to [`subscribe_broadcast`](Self::subscribe_broadcast)
    /// receivers on the shared channel — two concurrent broadcasts whose
    /// `send` calls interleave on the channel can arrive out of order. Sort
    /// by `sequence` before consuming the stream.
    ///
    /// # Single-delivery contract
    ///
    /// A subscriber that holds BOTH a [`broadcast::Receiver`] (via
    /// [`subscribe_broadcast`](Self::subscribe_broadcast)) AND a callback
    /// (via [`subscribe_async`](Self::subscribe_async)) will receive every
    /// event **twice** — once from the channel send below, once from the
    /// callback dispatch. Pick one path per subscriber.
    ///
    /// # Arguments
    ///
    /// * `agent_id` - The source agent ID
    /// * `session_id` - The source session ID
    /// * `event` - The event to broadcast
    pub async fn broadcast(&self, agent_id: &str, session_id: &str, event: AlephEvent) {
        self.broadcast_guarded(agent_id, session_id, event, None)
            .await;
    }

    pub(crate) async fn broadcast_guarded(
        &self,
        agent_id: &str,
        session_id: &str,
        event: AlephEvent,
        source: Option<Arc<dyn DeliveryGuard>>,
    ) {
        let sequence = self.sequence.fetch_add(1, Ordering::SeqCst);
        let mut global_event = GlobalEvent::new(agent_id, session_id, event, sequence);
        global_event.delivery = source.clone().map(LiveDelivery::new);

        trace!(
            agent_id,
            session_id,
            sequence,
            event_type = ?global_event.event.event_type(),
            "Broadcasting global event"
        );

        let send = || {
            // Send via broadcast channel for async subscribers if there are active receivers.
            // A subscriber who ALSO wired `subscribe_async` for the same event will see it
            // twice — see the "Single-delivery contract" doc above.
            if self.sender.receiver_count() > 0 {
                if let Err(e) = self.sender.send(global_event.clone()) {
                    trace!("No broadcast receivers: {}", e);
                }
            }
        };
        if source.is_none() {
            send();
        }

        // Collect matching callbacks and dispatch each in its own task.
        //
        // Contract: callbacks must be non-blocking. `tokio::spawn` does NOT
        // make a blocking closure safe — it merely moves the blockage onto
        // another runtime worker. Subscribers that need to do async work
        // must use the extract-and-respawn pattern: pull the data out of
        // the event synchronously, then spawn their own task (see the
        // `goal_wait` subscriber in `gateway::execution_engine::goal_wait`).
        // A callback that panics is caught and logged, because tokio records
        // the panic on the JoinHandle — which the bus never keeps — so
        // without the catch the panic would vanish together with the event.
        let callbacks = {
            let subscriptions = self.subscriptions.read().await;
            subscriptions
                .iter()
                .filter(|(_, sub)| sub.filter.matches(&global_event))
                .map(|(id, sub)| (id.clone(), Arc::clone(&sub.callback)))
                .collect::<Vec<_>>()
        };

        // Release the source before spawning callbacks. Each callback acquires
        // its own guard and must not contend with this same publication.
        if let Some(source) = source {
            let mut admitted = false;
            source.submit(Box::new(|| {
                send();
                admitted = true;
            }));
            if !admitted {
                return;
            }
        }
        for (id, callback) in callbacks {
            let event = global_event.clone();
            tokio::spawn(async move {
                if !event.can_deliver() {
                    return;
                }
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    callback(event);
                }));
                if outcome.is_err() {
                    warn!(
                        subscription_id = %id,
                        "Global event subscriber panicked; event dropped"
                    );
                }
            });
        }
    }

    /// Subscribe to global events (async version).
    ///
    /// This is the canonical subscription entry point. The callback is a
    /// synchronous closure dispatched per event inside its own
    /// `tokio::spawn`; see [`broadcast`](Self::broadcast) for the dispatch
    /// contract (non-blocking requirement, no per-subscriber ordering).
    ///
    /// The returned [`SubscriptionId`] is the ONLY handle to this
    /// subscription. It is a handle, not a guard: dropping it does not
    /// unsubscribe, so the subscription stays live — and leaking — until
    /// [`unsubscribe`](Self::unsubscribe) is called with it.
    pub async fn subscribe_async(
        &self,
        filter: EventFilter,
        callback: impl Fn(GlobalEvent) + Send + Sync + 'static,
    ) -> SubscriptionId {
        let id = SubscriptionId::new(uuid::Uuid::new_v4().to_string());
        let subscription = Subscription {
            filter,
            callback: Arc::new(callback),
        };

        let mut subscriptions = self.subscriptions.write().await;
        subscriptions.insert(id.clone(), subscription);

        debug!(subscription_id = %id, "Added global event subscription (async)");
        id
    }

    /// Get a broadcast receiver for async event handling.
    ///
    /// This is useful for components that want to process events
    /// asynchronously using `recv().await`.
    ///
    /// # Obligations
    ///
    /// * **Unfiltered.** The channel send happens before any subscriber
    ///   filter is consulted, so the receiver sees EVERY event on the bus —
    ///   including the ones no filtered subscriber matched. A caller that
    ///   wants the filtered view has to filter by hand.
    /// * **Lossy.** The channel is bounded (`DEFAULT_BUFFER_SIZE`). A
    ///   receiver that falls behind gets `RecvError::Lagged(n)` and those
    ///   `n` events are gone — the bus has no replay. After a `Lagged` the
    ///   caller must re-read the authoritative state instead of assuming
    ///   continuity.
    pub fn subscribe_broadcast(&self) -> broadcast::Receiver<GlobalEvent> {
        self.sender.subscribe()
    }
}

// GlobalBus is Send + Sync due to the use of tokio::sync::RwLock and AtomicU64.
// The broadcast::Sender is also Send + Sync when the item type (GlobalEvent) is Send.

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::types::{ProcessCompletionEvent, SubAgentCompletionEvent};
    use crate::event::EventType;
    use crate::sync_primitives::AtomicUsize;

    fn make_subagent_event() -> AlephEvent {
        AlephEvent::SubAgentCompleted(SubAgentCompletionEvent {
            agent_id: "a".into(),
            child_session_id: "s".into(),
            summary: "done".into(),
            success: true,
            error: None,
            request_id: None,
            request_ids: Vec::new(),
        })
    }

    fn make_process_event() -> AlephEvent {
        AlephEvent::ProcessCompleted(ProcessCompletionEvent {
            process_id: 1,
            command: "echo".into(),
            exit_code: 0,
            success: true,
            output_tail: "ok".into(),
            output_truncated: false,
        })
    }

    #[test]
    fn test_singleton_access() {
        // Access singleton multiple times and verify it's the same instance
        let bus1 = GlobalBus::global();
        let bus2 = GlobalBus::global();

        // Same pointer means same instance
        assert!(std::ptr::eq(bus1, bus2));
    }

    #[test]
    fn test_global_event_creation() {
        let event = GlobalEvent::new("agent-1", "session-1", make_subagent_event(), 42);

        assert_eq!(event.source_agent_id, "agent-1");
        assert_eq!(event.source_session_id, "session-1");
        assert_eq!(event.sequence, 42);
        assert!(event.timestamp > 0);
    }

    #[tokio::test]
    async fn guarded_completion_rechecks_after_wait_and_never_restores_a_grant() {
        struct Source(AtomicUsize);
        impl DeliveryGuard for Source {
            fn submit(&self, send: Box<dyn FnOnce() + '_>) {
                if self.0.load(Ordering::SeqCst) == 1 {
                    send();
                }
            }
        }
        let source = Arc::new(Source(AtomicUsize::new(1)));
        let bus = GlobalBus::new();
        let mut rx = bus.subscribe_broadcast();
        let callbacks = Arc::new(AtomicUsize::new(0));
        let count = callbacks.clone();
        let _sub = bus
            .subscribe_async(
                EventFilter::new(vec![EventType::ProcessCompleted]),
                move |_| {
                    count.fetch_add(1, Ordering::SeqCst);
                },
            )
            .await;
        let writers = bus.subscriptions.write().await;
        let blocked = bus.broadcast_guarded("a", "s", make_process_event(), Some(source.clone()));
        tokio::pin!(blocked);
        tokio::select! { biased; _ = &mut blocked => panic!("must wait for subscriptions"), _ = tokio::task::yield_now() => {} }
        source.0.store(0, Ordering::SeqCst);
        drop(writers);
        blocked.await;
        tokio::task::yield_now().await;
        assert!(rx.try_recv().is_err());
        assert_eq!(callbacks.load(Ordering::SeqCst), 0);
        source.0.store(1, Ordering::SeqCst);
        bus.broadcast_guarded("a", "s", make_process_event(), Some(source.clone()))
            .await;
        let event = rx.try_recv().unwrap();
        assert!(event.can_deliver());
        let replay: GlobalEvent =
            serde_json::from_slice(&serde_json::to_vec(&event).unwrap()).unwrap();
        assert!(!replay.can_deliver());
        let active = tokio::sync::RwLock::new(Vec::new());
        let held = active.write().await;
        let admission = event.delivery_scope(async {
            let mut runs = active.write().await;
            with_delivery_guard(|| runs.push(1))
        });
        tokio::pin!(admission);
        tokio::select! { biased; _ = &mut admission => panic!("must wait for admission"), _ = tokio::task::yield_now() => {} }
        source.0.store(0, Ordering::SeqCst);
        drop(held);
        assert_eq!(admission.await, None);
        assert!(active.read().await.is_empty());
        assert_eq!(with_delivery_guard(|| 1), Some(1));
        assert!(!event.can_deliver());
    }

    #[tokio::test]
    async fn test_broadcast_to_matching_subscribers() {
        let bus = GlobalBus::new();

        // Counter to track callback invocations
        let counter = Arc::new(AtomicUsize::new(0));
        let counter_clone = counter.clone();

        // Subscribe to SubAgentCompleted events
        let filter = EventFilter::new(vec![EventType::SubAgentCompleted]);
        let _sub_id = bus
            .subscribe_async(filter, move |_event| {
                counter_clone.fetch_add(1, Ordering::SeqCst);
            })
            .await;

        // Broadcast matching event
        bus.broadcast("agent-1", "session-1", make_subagent_event())
            .await;

        // Allow async processing
        tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;

        assert_eq!(counter.load(Ordering::SeqCst), 1);

        // Broadcast non-matching event
        bus.broadcast("agent-1", "session-1", make_process_event())
            .await;

        tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;

        // Counter should still be 1 (non-matching event)
        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }

    /// Both dimension filters are the same contract: of two broadcasts, only
    /// the one whose field matches the filter is delivered.
    async fn count_delivered_for(filter: EventFilter, broadcasts: [(&str, &str); 2]) -> usize {
        let bus = GlobalBus::new();

        let counter = Arc::new(AtomicUsize::new(0));
        let counter_clone = counter.clone();

        let _sub_id = bus
            .subscribe_async(filter, move |_event| {
                counter_clone.fetch_add(1, Ordering::SeqCst);
            })
            .await;

        for (agent_id, session_id) in broadcasts {
            bus.broadcast(agent_id, session_id, make_subagent_event())
                .await;
        }

        tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;

        counter.load(Ordering::SeqCst)
    }

    #[tokio::test]
    async fn test_filter_by_agent() {
        // Only the event from agent-1 should have matched
        let delivered = count_delivered_for(
            EventFilter::new(vec![EventType::SubAgentCompleted]).with_agent("agent-1"),
            [("agent-1", "session-1"), ("agent-2", "session-2")],
        )
        .await;

        assert_eq!(delivered, 1);
    }

    #[tokio::test]
    async fn test_filter_by_session() {
        // Only the event from session-1 should have matched
        let delivered = count_delivered_for(
            EventFilter::new(vec![EventType::SubAgentCompleted]).with_session("session-1"),
            [("agent-1", "session-1"), ("agent-1", "session-2")],
        )
        .await;

        assert_eq!(delivered, 1);
    }

    #[tokio::test]
    async fn test_multiple_subscribers() {
        let bus = GlobalBus::new();

        let counter1 = Arc::new(AtomicUsize::new(0));
        let counter1_clone = counter1.clone();

        let counter2 = Arc::new(AtomicUsize::new(0));
        let counter2_clone = counter2.clone();

        // Subscribe two subscribers
        let filter1 = EventFilter::new(vec![EventType::SubAgentCompleted]);
        let _sub1 = bus
            .subscribe_async(filter1, move |_event| {
                counter1_clone.fetch_add(1, Ordering::SeqCst);
            })
            .await;

        let filter2 = EventFilter::new(vec![EventType::SubAgentCompleted]);
        let _sub2 = bus
            .subscribe_async(filter2, move |_event| {
                counter2_clone.fetch_add(1, Ordering::SeqCst);
            })
            .await;

        // Broadcast event
        bus.broadcast("agent-1", "session-1", make_subagent_event())
            .await;

        tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;

        // Both subscribers should receive the event
        assert_eq!(counter1.load(Ordering::SeqCst), 1);
        assert_eq!(counter2.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn test_broadcast_receiver() {
        let bus = GlobalBus::new();

        let mut receiver = bus.subscribe_broadcast();

        // Broadcast event
        bus.broadcast("agent-1", "session-1", make_subagent_event())
            .await;

        // Receive via broadcast channel
        let received =
            tokio::time::timeout(tokio::time::Duration::from_millis(100), receiver.recv()).await;

        assert!(received.is_ok());
        let event = received.unwrap().unwrap();
        assert_eq!(event.source_agent_id, "agent-1");
        assert_eq!(event.source_session_id, "session-1");
    }

    #[test]
    fn test_global_event_serialization() {
        let event = GlobalEvent::new("agent-1", "session-1", make_subagent_event(), 123);

        let json = serde_json::to_string(&event).unwrap();
        assert!(json.contains("agent-1"));
        assert!(json.contains("session-1"));
        assert!(json.contains("123"));

        let parsed: GlobalEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.source_agent_id, "agent-1");
        assert_eq!(parsed.source_session_id, "session-1");
        assert_eq!(parsed.sequence, 123);
    }
}
