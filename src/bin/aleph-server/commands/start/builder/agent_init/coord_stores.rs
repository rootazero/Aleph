//! Lightweight store entries. The collaboration sources own the connections.
use alephcore::sync_primitives::Arc;
use alephcore::tasks::coordination::runtime::CoordRuntime;

/// The two handles over one `teams.db` store.
pub(super) struct TeamStoreHandles {
    /// The OWNERSHIP-SCOPED handle every RPC, tool and the dispatcher receive.
    pub scoped: Arc<dyn alephcore::teams::TeamStore>,
    /// The raw handle. Exactly one consumer: `register_agent_handlers` seals
    /// it at once into `teams::TeamTaskStores` for the deactivation freeze's
    /// team-task leg (round 11 N2), which must see every team the deactivated
    /// principal owns — through the scoped handle it would see only the teams
    /// visible to the admin running the deactivation. Never hand it to an RPC
    /// or a tool.
    pub unscoped: Arc<dyn alephcore::teams::TeamStore>,
}

pub(super) fn init_team_store(runtime: &Arc<CoordRuntime>) -> TeamStoreHandles {
    let store = Arc::new(alephcore::teams::SqliteTeamStore::deferred(runtime));
    TeamStoreHandles {
        scoped: alephcore::teams::ScopedTeamStore::wrap(store.clone()),
        unscoped: store,
    }
}

#[allow(clippy::type_complexity)]
type TeamsEvolution = (
    Option<Arc<dyn alephcore::teams::artifacts::ArtifactStore>>,
    Option<Arc<dyn alephcore::teams::events::EventLogStore>>,
    Option<Arc<dyn alephcore::teams::messages::MessageStore>>,
    Option<Arc<dyn alephcore::teams::sessions::SessionStore>>,
);

pub(super) fn init_teams_evolution_stores(runtime: &Arc<CoordRuntime>) -> TeamsEvolution {
    use alephcore::teams::{
        artifacts::SqliteArtifactStore, events::SqliteEventLogStore, messages::SqliteMessageStore,
        sessions::SqliteSessionStore,
    };
    (
        Some(Arc::new(SqliteArtifactStore::deferred(runtime))),
        Some(Arc::new(SqliteEventLogStore::deferred(runtime))),
        Some(Arc::new(SqliteMessageStore::deferred(runtime))),
        Some(Arc::new(SqliteSessionStore::deferred(runtime))),
    )
}

#[allow(clippy::type_complexity)]
type TeamComponents = (
    Option<Arc<alephcore::teams::messages::MessageRouter>>,
    Option<Arc<alephcore::teams::messages::Inbox>>,
    Option<Arc<alephcore::teams::sessions::SessionCoordinator>>,
);

/// Build higher-level team components (router, inbox, coordinator) from the
/// four lower-level stores. Anything `None` upstream gates the matching
/// higher-level component to `None`.
pub(super) fn build_team_components(
    message_store: &Option<Arc<dyn alephcore::teams::messages::MessageStore>>,
    event_store: &Option<Arc<dyn alephcore::teams::events::EventLogStore>>,
    team_session_store: &Option<Arc<dyn alephcore::teams::sessions::SessionStore>>,
    artifact_store: &Option<Arc<dyn alephcore::teams::artifacts::ArtifactStore>>,
    team_store: &Option<Arc<dyn alephcore::teams::TeamStore>>,
    escalation_rules: alephcore::teams::messages::EscalationRule,
) -> TeamComponents {
    let message_router: Option<Arc<alephcore::teams::messages::MessageRouter>> =
        match (message_store.as_ref(), event_store.as_ref()) {
            (Some(ms), Some(es)) => {
                use alephcore::teams::messages::MessageRouter;
                // The router is a global singleton while leaders are per-team:
                // escalation resolves each message's leader through the team
                // store at send time (a construction-time leader id can never
                // be right here). The escalation thresholds are mapped from the
                // optional [team_messages] TOML at the boot site (parallel to
                // the [team_dispatcher] / [team_broadcast] mappings).
                let mut router = MessageRouter::new(ms.clone(), es.clone(), escalation_rules, None);
                if let Some(ts) = team_store.as_ref() {
                    router = router.with_team_store(ts.clone());
                }
                Some(Arc::new(router))
            }
            _ => None,
        };

    let inbox: Option<Arc<alephcore::teams::messages::Inbox>> =
        match (message_store.as_ref(), event_store.as_ref()) {
            (Some(ms), Some(es)) => {
                use alephcore::teams::messages::Inbox;
                Some(Arc::new(Inbox::new(ms.clone(), es.clone())))
            }
            _ => None,
        };

    let session_coordinator: Option<Arc<alephcore::teams::sessions::SessionCoordinator>> = match (
        team_session_store.as_ref(),
        message_router.as_ref(),
        event_store.as_ref(),
        artifact_store.as_ref(),
    ) {
        (Some(ss), Some(mr), Some(es), Some(a_s)) => {
            use alephcore::teams::sessions::SessionCoordinator;
            Some(Arc::new(SessionCoordinator::new(
                ss.clone(),
                mr.clone(),
                es.clone(),
                a_s.clone(),
            )))
        }
        _ => None,
    };

    (message_router, inbox, session_coordinator)
}
