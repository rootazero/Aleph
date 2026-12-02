//! Browser preview routes are projections of authenticated provider receipts and events.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use aleph_browser_provider_ipc::{BoundaryCause as WireCause, BrowserReceipt, ControlEvent, Event};
use aleph_protocol::browser_live::{BrowserTargetBinding, ClosedReason, InterventionSummary};

use crate::browser::live::lifecycle::BrowserLiveLifecycle;
use crate::browser::live::navigation_gate::{
    BoundaryCause, BoundaryScope, DocumentBoundary, DocumentBoundarySink,
};
use crate::capability::provider::ProviderState;
use crate::gateway::browser_provider::{BrowserProviderLease, BrowserProviderRuntime};

const MAX_TRACKED_TARGETS: usize = 4096;

type SessionKey = (String, String);
type TargetKey = (String, String, String);

fn target_key(target: &BrowserTargetBinding) -> TargetKey {
    (
        target.profile.clone(),
        target.browser_session_id.clone(),
        target.target_id.clone(),
    )
}

#[derive(Default)]
struct Routes {
    generation: u64,
    invalid: bool,
    epochs: HashMap<TargetKey, u64>,
    closed_targets: HashSet<TargetKey>,
    closed_sessions: HashSet<SessionKey>,
    resources: HashMap<String, TargetKey>,
}

pub(crate) struct ProviderPreviews {
    routes: Mutex<Routes>,
    lifecycle: BrowserLiveLifecycle,
    runtime: BrowserProviderRuntime,
}

impl ProviderPreviews {
    pub(crate) fn install(
        runtime: BrowserProviderRuntime,
        lifecycle: BrowserLiveLifecycle,
        intervention: Arc<dyn Fn(InterventionSummary) + Send + Sync>,
    ) -> Option<Arc<Self>> {
        let previews = Arc::new(Self {
            routes: Mutex::default(),
            lifecycle,
            runtime,
        });
        let weak = Arc::downgrade(&previews);
        if !previews.runtime.set_event_sink(Arc::new(move |event| {
            if let Some(previews) = weak.upgrade() {
                previews.on_event(event, intervention.as_ref());
            }
        })) {
            return None;
        }
        let weak = Arc::downgrade(&previews);
        let mut changes = previews.runtime.subscribe();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                while changes.changed().await.is_ok() {
                    let snapshot = changes.borrow_and_update().clone();
                    let Some(previews) = weak.upgrade() else {
                        break;
                    };
                    previews.on_state(
                        snapshot.generation,
                        snapshot.state == ProviderState::Ready && snapshot.accepting,
                    );
                }
            });
        }
        Some(previews)
    }

    fn close_all(&self, routes: &mut Routes) {
        for (id, _) in routes.resources.drain() {
            let _ = self.lifecycle.close(&id, ClosedReason::EngineExited);
        }
    }

    fn enter_generation(&self, routes: &mut Routes, generation: u64) -> bool {
        if generation < routes.generation {
            return false;
        }
        if generation > routes.generation {
            self.close_all(routes);
            *routes = Routes {
                generation,
                ..Routes::default()
            };
        }
        !routes.invalid
    }

    fn on_state(&self, generation: u64, ready: bool) {
        let mut routes = self
            .routes
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if ready {
            self.enter_generation(&mut routes, generation);
        } else if generation == routes.generation {
            self.close_all(&mut routes);
        }
    }

    fn on_event(&self, event: &ControlEvent, intervention: &dyn Fn(InterventionSummary)) {
        let mut routes = self
            .routes
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !self.enter_generation(&mut routes, event.generation) {
            return;
        }
        match &event.event {
            Event::DocumentBoundary {
                profile,
                browser_session_id,
                target_id,
                epochs,
                cause,
            } => {
                for (target, epoch) in epochs {
                    let entry = routes
                        .epochs
                        .entry((profile.clone(), browser_session_id.clone(), target.clone()))
                        .or_default();
                    *entry = (*entry).max(*epoch);
                }
                self.lifecycle.document_boundary(&DocumentBoundary {
                    profile: profile.clone(),
                    browser_session_id: browser_session_id.clone(),
                    scope: target_id.as_ref().map_or(BoundaryScope::AllTargets, |id| {
                        BoundaryScope::Target(id.clone())
                    }),
                    cause: match cause {
                        WireCause::TopLevelNavigation => BoundaryCause::TopLevelNavigation,
                        WireCause::SameDocumentNavigation => BoundaryCause::SameDocumentNavigation,
                        WireCause::AgentNavigation => BoundaryCause::AgentNavigation,
                        WireCause::HumanNavigation => BoundaryCause::HumanNavigation,
                        WireCause::EventGap => BoundaryCause::EventGap,
                        WireCause::Unattributed => BoundaryCause::Unattributed,
                    },
                });
            }
            Event::TargetClosed { target, reason } => {
                let key = target_key(target);
                routes.closed_targets.insert(key.clone());
                routes.resources.retain(|_, bound| *bound != key);
                let _ = self.lifecycle.close_target(
                    &target.profile,
                    &target.browser_session_id,
                    &target.target_id,
                    *reason,
                );
            }
            Event::SessionClosed {
                profile,
                browser_session_id,
                reason,
            } => {
                routes
                    .closed_sessions
                    .insert((profile.clone(), browser_session_id.clone()));
                routes
                    .resources
                    .retain(|_, (p, s, _)| p != profile || s != browser_session_id);
                let _ = self
                    .lifecycle
                    .close_session(profile, browser_session_id, *reason);
            }
            Event::Intervention { summary } => intervention(summary.clone()),
            Event::ViewerReleased { .. } | Event::ViewerState { .. } => {}
        }
        if routes.epochs.len() + routes.closed_targets.len() + routes.closed_sessions.len()
            > MAX_TRACKED_TARGETS
        {
            self.close_all(&mut routes);
            *routes = Routes {
                generation: event.generation,
                invalid: true,
                ..Routes::default()
            };
        }
    }

    pub(crate) fn publish<T>(
        &self,
        lease: &BrowserProviderLease,
        receipt: &BrowserReceipt,
        publish: impl FnOnce() -> Result<
            (String, T),
            crate::builtin_tools::browser_tools::present::PresentError,
        >,
    ) -> Result<T, crate::builtin_tools::browser_tools::present::PresentError> {
        use crate::builtin_tools::browser_tools::present::PresentError;

        let mut routes = self
            .routes
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let state = self.runtime.snapshot();
        if lease.is_closed()
            || state.generation != lease.generation()
            || state.state != ProviderState::Ready
            || !state.accepting
            || !self.enter_generation(&mut routes, lease.generation())
        {
            return Err(PresentError::OwnerGone);
        }
        let key = target_key(&receipt.target);
        if routes
            .closed_sessions
            .contains(&(key.0.clone(), key.1.clone()))
            || routes.closed_targets.contains(&key)
            || routes
                .epochs
                .get(&key)
                .is_some_and(|epoch| *epoch > receipt.document_epoch)
        {
            return Err(PresentError::OwnerGone);
        }
        if !routes.epochs.contains_key(&key)
            && routes.epochs.len() + routes.closed_targets.len() + routes.closed_sessions.len()
                >= MAX_TRACKED_TARGETS
        {
            self.close_all(&mut routes);
            *routes = Routes {
                generation: lease.generation(),
                invalid: true,
                ..Routes::default()
            };
            return Err(PresentError::OwnerGone);
        }
        routes.epochs.insert(key.clone(), receipt.document_epoch);
        // Close or expiry can remove a resource without a provider event.
        routes
            .resources
            .retain(|id, _| self.lifecycle.resources().get_active(id).is_some());
        let (id, value) = publish()?;
        routes.resources.insert(id, key);
        Ok(value)
    }

    pub(crate) fn viewer_epoch(
        &self,
        id: &str,
        target: &BrowserTargetBinding,
        generation: u64,
    ) -> Option<u64> {
        let routes = self
            .routes
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let key = target_key(target);
        if routes.invalid
            || routes.generation != generation
            || routes.resources.get(id) != Some(&key)
        {
            return None;
        }
        routes.epochs.get(&key).copied()
    }
}
