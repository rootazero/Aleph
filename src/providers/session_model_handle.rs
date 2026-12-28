//! Process-global per-session model preference.
//!
//! A user pick or a confirmed agent proposal binds a model to the session.
//! The bridge reads the selection when binding a new
//! run. Provider fallback during that run follows the configured failure policy.
//!
//! The process-global, lock-guarded state is keyed by the canonical
//! `SessionKey` string. The tool writes it from `TURN_CONTEXT`; the Harness
//! bridge reads the same key for execution and context estimation.
//!
//! # The map is a cache; the session row is the record
//!
//! This map used to be the whole story, on the argument that a per-conversation
//! model preference is soft UX state that may as well reset on restart. That
//! argument does not survive contact with what the map is asked: a process-only
//! table does not answer "nothing was pinned" after a restart, it answers a
//! *different question* than the one asked, with the same shape — the user who
//! switched this conversation to a wider model yesterday gets silently served
//! by the agent default today, and the only symptom is the bill.
//!
//! So a pick is now also written to the session's `identity_meta.custom` under
//! [`MODEL_PIN_SESSION_KEY`], through a boot-installed [`SessionPinSink`], and
//! read back into this map by `execution_engine::turn_model` at the start of a
//! run whose session has no live entry. Every existing reader still reads the
//! map and is unchanged: rehydration happens before they run.
//!
//! The sink is a process-global rather than a constructor argument on purpose.
//! Every selection awaits durable acceptance before publishing a new pin.

use tracing::warn;

mod selectable;
pub use selectable::{ModelSelectionError, SelectableModelsSnapshot};

use crate::capability::{CapabilitySlot, MissingSemantics, SlotStatus};
use crate::sync_primitives::RwLock;
use std::collections::HashMap;
use std::sync::OnceLock;

impl SelectableModelsSnapshot {
    pub(crate) fn delegation_origin(
        &self,
        config: &crate::Config,
        session: Option<&str>,
    ) -> Option<aleph_protocol::providers::ModelTarget> {
        use aleph_protocol::providers::ModelTarget;
        let provider_default = |provider: &str| {
            let model = config.providers.get(provider)?.default_model();
            self.resolve(Some(provider), model).ok()?;
            Some(ModelTarget {
                provider: provider.into(),
                model: model.into(),
            })
        };
        if let Some(key) = session {
            if let Some(served) = crate::providers::route_witness::current_served(key) {
                return match served.model_id() {
                    Some(model) => Some(ModelTarget {
                        provider: served.provider.clone(),
                        model: model.into(),
                    }),
                    None => provider_default(&served.provider),
                };
            }
            if let Some(pin) = get_session_model(key) {
                if let Ok(resolved) = self.resolve(pin.provider.as_deref(), &pin.model) {
                    return Some(ModelTarget {
                        provider: resolved.provider?,
                        model: resolved.model,
                    });
                }
            }
        }
        provider_default(config.general.default_provider.as_deref()?)
    }
}

/// A session's chosen model, optionally pinned to a provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionModelPref {
    /// Provider id to pin (e.g. `"openai"`). `None` = let the bridge fall back
    /// to the live default provider (the model is still stamped onto it).
    pub provider: Option<String>,
    /// Model id to stamp onto every request for this session.
    pub model: String,
}

/// A session model preference together with the generation that produced it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionModelSnapshot {
    pub pref: Option<SessionModelPref>,
    pub generation: u64,
}

/// The result of one atomic live-map update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionModelUpdate {
    pub pref: Option<SessionModelPref>,
    pub generation: u64,
    /// Whether the live map changed.
    pub accepted: bool,
    /// Whether the update was durably accepted. Legacy synchronous callers may
    /// leave this false when no async store path is available.
    pub durable: bool,
}

/// `identity_meta.custom` key under which a session's model pick is persisted.
///
/// Fourth twin of `EXEC_TIER_SESSION_KEY` / `MODE_SESSION_KEY` /
/// `THINK_LEVEL_SESSION_KEY`: same carrier, same "absent means follow the
/// agent's configured model" contract, a different axis.
pub const MODEL_PIN_SESSION_KEY: &str = "model_pin";

/// `identity_meta.custom` key for the provider a pick pinned alongside its
/// model, when it named one.
///
/// A second key rather than a JSON object under [`MODEL_PIN_SESSION_KEY`]:
/// every other knob in that bag is a flat string, and `sessions.patch` merges
/// the bag key-by-key — a nested object would be replaced wholesale by any
/// writer that only meant to change the model.
pub const MODEL_PIN_PROVIDER_SESSION_KEY: &str = "model_pin_provider";

/// `identity_meta.custom` key for the generation of a session model pick.
///
/// It is kept beside the model and provider keys in the same session metadata
/// row, so the durable selection and its ordering are one carrier.
pub const MODEL_PIN_GENERATION_SESSION_KEY: &str = "model_pin_generation";

#[derive(Clone, Debug)]
struct SessionModelState {
    pref: Option<SessionModelPref>,
    generation: u64,
}

static SESSION_MODELS: OnceLock<RwLock<HashMap<String, SessionModelState>>> = OnceLock::new();

fn map() -> &'static RwLock<HashMap<String, SessionModelState>> {
    SESSION_MODELS.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Makes a pick outlive the process that recorded it.
///
/// Implemented in the gateway (the layer that owns the session store) and
/// installed once at boot, because `providers` must not depend on it. `pref`
/// is `None` for "the pin was cleared".
#[async_trait::async_trait]
pub trait SessionPinSink: Send + Sync {
    /// Persist the pin for `session_key` with its ordering generation, or
    /// clear it when `pref` is `None`.
    ///
    /// This is required so every installed sink receives the generation-aware
    /// write. A sink cannot accidentally fall back to an unconditional legacy
    /// persistence path and allow an older spawned task to overwrite newer
    /// durable state.
    fn persist_with_generation(
        &self,
        session_key: &str,
        pref: Option<&SessionModelPref>,
        generation: u64,
    );

    /// Persist through the async session-store control seam and report whether
    /// the durable row accepted this generation. Selection control uses this
    /// method so a failed durable write cannot be reported as success.
    async fn persist_with_generation_durable(
        &self,
        session_key: &str,
        pref: Option<&SessionModelPref>,
        generation: u64,
    ) -> Result<(), String> {
        let _ = (session_key, pref, generation);
        Err("durable session pin sink is unsupported".to_string())
    }

    /// Compatibility entry point for callers that predate generations.
    /// Legacy writes use generation zero.
    fn persist(&self, session_key: &str, pref: Option<&SessionModelPref>) {
        self.persist_with_generation(session_key, pref, 0);
    }
}

/// `FailsClosed`: the selectable resolver refuses control selections until a
/// sink is installed. Legacy in-process setters remain available for
/// rehydration and compatibility, but they do not make a durable selection
/// claim when the sink is absent.
static PIN_SINK: CapabilitySlot<std::sync::Arc<dyn SessionPinSink>> =
    CapabilitySlot::new("providers/session-pin-sink", MissingSemantics::FailsClosed);

/// The handle above, type-erased for the roster — see
/// [`crate::spend::global_ledger_slot`] for why this shape.
pub(crate) const fn pin_sink_slot() -> &'static dyn SlotStatus {
    &PIN_SINK
}

/// Install the durability sink. First call wins (one boot, one sink).
///
/// Absent — compatibility setters and isolated tests may still update the
/// in-memory map, but the production selectable control path refuses to report
/// success until a session store is installed.
pub fn install_pin_sink(sink: std::sync::Arc<dyn SessionPinSink>) {
    let _ = PIN_SINK.install(sink);
}

fn sink() -> Option<&'static std::sync::Arc<dyn SessionPinSink>> {
    PIN_SINK.get()
}

/// Whether the production selection seam can preserve a pin across restart.
/// Tests may install a task-local selectable snapshot without booting the
/// gateway, but the production resolver must not report success while its
/// durable sink is absent.
pub(crate) fn pin_sink_installed() -> bool {
    sink().is_some()
}

/// Record the model preference for `session_key`, overwriting any prior pick.
///
/// Writes through to the session row when a sink is installed, so the pick
/// survives a restart. Both halves happen here because this is the one seam
/// every writer uses — a caller cannot pick "memory only" by accident.
pub fn set_session_model(session_key: &str, provider: Option<String>, model: String) {
    update_session_model(session_key, Some(SessionModelPref { provider, model }));
}

/// Atomically update the live selection and return the exact selection and
/// generation sent to the compatibility sink. The control path uses
/// `update_session_model_durable` below to await durable acceptance. A
/// generation at `u64::MAX` is terminal...
pub(crate) fn update_session_model(
    session_key: &str,
    pref: Option<SessionModelPref>,
) -> SessionModelUpdate {
    let update = {
        let mut guard = map().write().unwrap_or_else(|e| e.into_inner());
        let existing = guard.get(session_key);
        if let Some(existing) = existing {
            if existing.generation == u64::MAX {
                warn!(
                    session_key,
                    "refusing session model update because generation reached u64::MAX"
                );
                return SessionModelUpdate {
                    pref: existing.pref.clone(),
                    generation: u64::MAX,
                    accepted: false,
                    durable: false,
                };
            }
        }
        let generation = existing.map_or(0, |state| state.generation) + 1;
        guard.insert(
            session_key.to_string(),
            SessionModelState {
                pref: pref.clone(),
                generation,
            },
        );
        SessionModelUpdate {
            pref,
            generation,
            accepted: true,
            durable: sink().is_some(),
        }
    };
    if update.accepted {
        if let Some(sink) = sink() {
            sink.persist_with_generation(session_key, update.pref.as_ref(), update.generation);
        }
    }
    update
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ModelChangeError {
    #[error("Model change requires single-use user confirmation in the proposing turn.")]
    Unconfirmed,
    #[error("Model change expired or the session selection changed. Propose again.")]
    Stale,
    #[error("The proposed provider or model is no longer eligible. Use list_models to refresh.")]
    Ineligible,
    #[error("Model pin generation exhausted; model unchanged.")]
    Exhausted,
    #[error("Model selection could not be durably persisted; model unchanged.")]
    Persistence,
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static TEST_PIN_SINK: std::sync::Arc<dyn SessionPinSink>;
}

fn control_sink() -> Option<std::sync::Arc<dyn SessionPinSink>> {
    #[cfg(test)]
    if let Ok(sink) = TEST_PIN_SINK.try_with(Clone::clone) {
        return Some(sink);
    }
    sink().cloned()
}

/// Serialize only writers of this session. Neither publication lock crosses I/O.
pub(crate) async fn update_session_model_durable(
    session_key: &str,
    pref: SessionModelPref,
    mount: &str,
    expected: Option<(u64, tokio::time::Instant)>,
) -> Result<SessionModelUpdate, ModelChangeError> {
    static WRITERS: OnceLock<crate::sync_primitives::KeyedAsyncLocks> = OnceLock::new();
    let writer = WRITERS.get_or_init(Default::default).slot(session_key);
    let _writer = writer.lock().await;
    let previous = {
        let catalog = ModelCatalog::current();
        let routes = catalog.lock();
        let previous = routes.pin(session_key);
        if expected.is_some_and(|(generation, deadline)| {
            previous.generation != generation || tokio::time::Instant::now() >= deadline
        }) {
            return Err(ModelChangeError::Stale);
        }
        let catalog = routes.catalog().ok_or(ModelChangeError::Ineligible)?;
        let provider = pref
            .provider
            .as_deref()
            .ok_or(ModelChangeError::Ineligible)?;
        if catalog.mount(provider) != Some(mount)
            || catalog.resolve(Some(provider), &pref.model).is_err()
        {
            return Err(ModelChangeError::Ineligible);
        }
        previous
    };
    let generation = previous
        .generation
        .checked_add(1)
        .ok_or(ModelChangeError::Exhausted)?;
    let sink = control_sink().ok_or(ModelChangeError::Persistence)?;
    sink.persist_with_generation_durable(session_key, Some(&pref), generation)
        .await
        .map_err(|error| {
            warn!(session_key, %error, "failed to persist session model selection");
            ModelChangeError::Persistence
        })?;

    let mut pins = map().write().unwrap_or_else(|e| e.into_inner());
    let current = snapshot_for(&pins, session_key);
    if current == previous {
        pins.insert(
            session_key.to_owned(),
            SessionModelState {
                pref: Some(pref.clone()),
                generation,
            },
        );
    } else if current.generation != generation || current.pref.as_ref() != Some(&pref) {
        // Rehydration can already have installed this write or a newer selection.
        return Err(ModelChangeError::Stale);
    }
    Ok(SessionModelUpdate {
        pref: Some(pref),
        generation,
        accepted: true,
        durable: true,
    })
}

/// Install a pin read back from durable storage, **without** disturbing a live
/// one.
///
/// Called by `execution_engine::turn_model` at run start. The guard matters:
/// after a restart the map is empty and the stored value is the only truth, but
/// within a live process the map is at least as new as the row (every write
/// goes to both, in that order), so a rehydrate that overwrote would resurrect
/// a pick the user just replaced — for exactly the window between the write and
/// the store's acknowledgement.
///
/// Returns `true` when the pin was installed.
pub fn hydrate_session_model(session_key: &str, pref: SessionModelPref) -> bool {
    hydrate_session_model_at_generation(session_key, pref, 0)
}

/// Install a durable selection only when it is newer than the live state.
/// Generation zero is the compatibility value for rows written before the
/// generation key existed.
pub fn hydrate_session_model_at_generation(
    session_key: &str,
    pref: SessionModelPref,
    generation: u64,
) -> bool {
    let mut guard = map().write().unwrap_or_else(|e| e.into_inner());
    if guard
        .get(session_key)
        .is_some_and(|state| state.generation >= generation)
    {
        return false;
    }
    guard.insert(
        session_key.to_string(),
        SessionModelState {
            pref: Some(pref),
            generation,
        },
    );
    true
}

/// Read the model preference for `session_key`, if one was set this run.
#[must_use]
pub fn get_session_model(session_key: &str) -> Option<SessionModelPref> {
    get_session_model_snapshot(session_key).pref
}

/// Read the live preference and its ordering generation as one snapshot.
#[must_use]
pub fn get_session_model_snapshot(session_key: &str) -> SessionModelSnapshot {
    snapshot_for(
        &map().read().unwrap_or_else(|e| e.into_inner()),
        session_key,
    )
}

fn snapshot_for(
    models: &HashMap<String, SessionModelState>,
    session_key: &str,
) -> SessionModelSnapshot {
    models.get(session_key).map_or(
        SessionModelSnapshot {
            pref: None,
            generation: 0,
        },
        |state| SessionModelSnapshot {
            pref: state.pref.clone(),
            generation: state.generation,
        },
    )
}

/// Drop a session's preference (revert to the agent/flow default).
///
/// Clears the durable record too. A clear that only emptied the map would be
/// undone by a later request-boundary rehydrate — the pin would come back
/// from the row, which is worse than never having been clearable.
pub fn clear_session_model(session_key: &str) {
    update_session_model(session_key, None);
}

/// One live publication for provider keys, model roster, and readiness.
/// Missing boot publication refuses selection in every build, including tests.
static PINNABLE_PROVIDERS: CapabilitySlot<RwLock<std::sync::Arc<SelectableModelsSnapshot>>> =
    CapabilitySlot::new("providers/pinnable-set", MissingSemantics::FailsClosed);

/// The handle above, type-erased for the roster — see
/// [`crate::spend::global_ledger_slot`] for why this shape.
pub(crate) const fn pinnable_providers_slot() -> &'static dyn SlotStatus {
    &PINNABLE_PROVIDERS
}

/// Install the boot projection. Reloads swap this same slot's immutable value.
pub fn publish_selectable_models(snapshot: SelectableModelsSnapshot) {
    if let Some(handle) = PINNABLE_PROVIDERS.get() {
        let mut current = handle.write().unwrap_or_else(|e| e.into_inner());
        *current = std::sync::Arc::new(snapshot);
    } else {
        let _ = PINNABLE_PROVIDERS.install(RwLock::new(std::sync::Arc::new(snapshot)));
    }
}

/// Called with the discovery epoch held; use current readiness and roster.
pub(crate) fn publish_discovered(
    provider: &str,
    models: &[crate::providers::model_catalog::discovery::DiscoveredModel],
) {
    update_discovered(|snapshot| *snapshot = snapshot.replace_discovered(provider, models));
}

pub(crate) fn revoke_config_selection(affected: impl Fn(&str) -> bool) {
    update_discovered(|snapshot| snapshot.revoke_routes(affected, false));
}

pub(crate) fn update_configured_selection(config: &crate::Config, affected: impl Fn(&str) -> bool) {
    update_discovered(|snapshot| {
        snapshot.revoke_routes(affected, false);
        snapshot.replace_configured_roster(config);
    });
}

/// Under the mutation fence, restore only the route that was eligible just
/// before its credential was refreshed and whose exact transport was swapped.
pub(crate) fn restore_refreshed_credential(provider: &str) {
    update_discovered(|snapshot| snapshot.restore_refreshed_credential(provider));
}

pub(crate) fn revoke_vault_discovery(affected: impl Fn(&str) -> bool) {
    update_discovered(|snapshot| snapshot.revoke_routes(affected, true));
}

fn update_discovered(update: impl FnOnce(&mut SelectableModelsSnapshot)) {
    // A test scope owns its own slot: update that snapshot in place and never
    // touch the process-global slot, so parallel tests cannot observe each
    // other's discovered rows.
    #[cfg(test)]
    {
        let mut update = Some(update);
        let outcome = TEST_SELECTABLE_MODELS.try_with(|slot| {
            let Some(slot) = slot else {
                return None;
            };
            let mut current = slot.write().unwrap_or_else(|e| e.into_inner());
            let update = update.take().expect("update once");
            update(std::sync::Arc::make_mut(&mut current));
            Some(())
        });
        // Applied to the scoped slot, or the scope deliberately holds no
        // snapshot: in both cases the global slot stays untouched.
        if outcome.is_err() {
            let update = update.take().expect("update once");
            apply_discovered_update(update);
        }
    }
    #[cfg(not(test))]
    apply_discovered_update(update);
}

/// Apply a discovered-row mutation to the process-global publication slot.
fn apply_discovered_update(update: impl FnOnce(&mut SelectableModelsSnapshot)) {
    if let Some(handle) = PINNABLE_PROVIDERS.get() {
        let mut current = handle.write().unwrap_or_else(|e| e.into_inner());
        update(std::sync::Arc::make_mut(&mut current));
    }
}

/// Refresh the roster/readiness after an existing live provider reload. The
/// routable keys remain those actually wired by the run builder at boot.
/// No boot publication means no permission to install one via a config write.
pub fn refresh_selectable_models(
    config: &tokio::sync::RwLockReadGuard<'_, crate::config::Config>,
    prepare: impl Fn(
        &SelectableModelsSnapshot,
        std::collections::BTreeSet<String>,
    ) -> SelectableModelsSnapshot,
) {
    use crate::providers::model_catalog::discovery_authority;
    let Some(handle) = PINNABLE_PROVIDERS.get() else {
        return;
    };
    loop {
        let revision = discovery_authority::discovery_revision(config);
        let previous = handle.read().unwrap_or_else(|e| e.into_inner()).clone();
        // Credential resolution and snapshot construction must precede the
        // epoch/slot critical section; vault mutations take vault -> epoch.
        let mut next = prepare(&previous, previous.routable.clone());
        next.preserve_mounted_routes(&previous);
        let next = std::sync::Arc::new(next);
        if discovery_authority::commit_if_current(config, revision, || {
            replace_selectable_if_unchanged(handle, &previous, next)
        }) == Some(true)
        {
            return;
        }
    }
}

fn replace_selectable_if_unchanged(
    handle: &RwLock<std::sync::Arc<SelectableModelsSnapshot>>,
    previous: &std::sync::Arc<SelectableModelsSnapshot>,
    next: std::sync::Arc<SelectableModelsSnapshot>,
) -> bool {
    let mut current = handle.write().unwrap_or_else(|e| e.into_inner());
    if !std::sync::Arc::ptr_eq(&current, previous) {
        return false;
    }
    *current = next;
    true
}

/// Record a provider-less boot; selection still fails closed.
pub fn decline_pinnable_providers(because: &'static str) {
    PINNABLE_PROVIDERS.decline(because);
}

/// A caller retains one immutable generation while a reload publishes another.
pub fn selectable_models() -> Option<std::sync::Arc<SelectableModelsSnapshot>> {
    ModelCatalog::current().snapshot()
}

type Catalog = RwLock<std::sync::Arc<SelectableModelsSnapshot>>;

/// Carry the publication source across task boundaries without freezing its contents.
pub(crate) enum ModelCatalog {
    Live,
    #[cfg(test)]
    Scoped(Option<std::sync::Arc<Catalog>>),
}

pub(crate) struct ModelRoutes<'a> {
    pins: std::sync::RwLockReadGuard<'static, HashMap<String, SessionModelState>>,
    catalog: Option<std::sync::RwLockReadGuard<'a, std::sync::Arc<SelectableModelsSnapshot>>>,
}

impl ModelCatalog {
    pub(crate) fn current() -> Self {
        #[cfg(test)]
        if let Ok(slot) = TEST_SELECTABLE_MODELS.try_with(Clone::clone) {
            return Self::Scoped(slot);
        }
        Self::Live
    }

    fn slot(&self) -> Option<&Catalog> {
        match self {
            Self::Live => PINNABLE_PROVIDERS.get(),
            #[cfg(test)]
            Self::Scoped(slot) => slot.as_deref(),
        }
    }

    pub(crate) fn publish_policy(&self, config: &crate::Config) {
        if let Some(slot) = self.slot() {
            let policy = crate::providers::model_policy::ModelPolicy::from_config(config);
            let mut current = slot.write().unwrap_or_else(|e| e.into_inner());
            std::sync::Arc::make_mut(&mut current).policy = policy;
        }
    }

    pub(crate) fn snapshot(&self) -> Option<std::sync::Arc<SelectableModelsSnapshot>> {
        Some(
            self.slot()?
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        )
    }

    pub(crate) fn lock(&self) -> ModelRoutes<'_> {
        let catalog = self.slot();
        ModelRoutes {
            pins: map().read().unwrap_or_else(|e| e.into_inner()),
            catalog: catalog.map(|slot| slot.read().unwrap_or_else(|e| e.into_inner())),
        }
    }
}

impl ModelRoutes<'_> {
    pub(crate) fn pin(&self, key: &str) -> SessionModelSnapshot {
        snapshot_for(&self.pins, key)
    }

    pub(crate) fn catalog(&self) -> Option<&SelectableModelsSnapshot> {
        self.catalog.as_deref().map(|snapshot| snapshot.as_ref())
    }
}

#[cfg(test)]
tokio::task_local! {
    static TEST_SELECTABLE_MODELS: Option<std::sync::Arc<Catalog>>;
}

#[cfg(test)]
pub(crate) fn carry_test_catalog<F: std::future::Future>(
    future: F,
) -> impl std::future::Future<Output = F::Output> {
    let catalog = ModelCatalog::current();
    async move {
        match catalog {
            ModelCatalog::Scoped(slot) => TEST_SELECTABLE_MODELS.scope(slot, future).await,
            ModelCatalog::Live => future.await,
        }
    }
}

/// Explicit task-scoped installation avoids global-test races, including
/// tests for missing publication. The production path has no bypass.
#[cfg(test)]
pub(crate) async fn with_test_selectable_models<T>(
    snapshot: Option<SelectableModelsSnapshot>,
    future: impl std::future::Future<Output = T>,
) -> T {
    TEST_SELECTABLE_MODELS
        .scope(
            snapshot
                .map(|snapshot| std::sync::Arc::new(RwLock::new(std::sync::Arc::new(snapshot)))),
            future,
        )
        .await
}

#[must_use]
pub fn pinnable_providers() -> Option<std::collections::BTreeSet<String>> {
    selectable_models().map(|snapshot| snapshot.routable.clone())
}

/// Resolve before any session or durable state is written. No publication is
/// an explicit refusal, not a test/preboot bypass.
pub fn validate_persisted_model(
    pref: &SessionModelPref,
) -> Result<SessionModelPref, ModelSelectionError> {
    let snapshot = selectable_models().ok_or(ModelSelectionError::Unavailable)?;
    match pref.provider.as_deref() {
        Some(provider) => snapshot.resolve(Some(provider), &pref.model),
        None => snapshot.resolve_raw(&pref.model),
    }
}

pub fn resolve_selectable_model(
    provider: Option<&str>,
    model: &str,
) -> Result<SessionModelPref, ModelSelectionError> {
    resolve_selectable_mount(provider, model).map(|(pref, _)| pref)
}

pub(crate) fn resolve_selectable_mount(
    provider: Option<&str>,
    model: &str,
) -> Result<(SessionModelPref, String), ModelSelectionError> {
    #[cfg(test)]
    let test_publication = TEST_SELECTABLE_MODELS.try_with(|_| true).unwrap_or(false);
    #[cfg(not(test))]
    let test_publication = false;
    if !test_publication && !pin_sink_installed() {
        return Err(ModelSelectionError::Unavailable);
    }
    let catalog = selectable_models().ok_or(ModelSelectionError::Unavailable)?;
    let pref = catalog.resolve(provider, model)?;
    let mount = pref
        .provider
        .as_deref()
        .and_then(|name| catalog.mount(name))
        .ok_or(ModelSelectionError::Unavailable)?;
    Ok((pref, mount.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_get_clear_roundtrip() {
        let key = "test:session:roundtrip";
        assert_eq!(get_session_model(key), None);
        set_session_model(key, Some("openai".to_string()), "gpt-5".to_string());
        assert_eq!(
            get_session_model(key),
            Some(SessionModelPref {
                provider: Some("openai".to_string()),
                model: "gpt-5".to_string(),
            })
        );
        // Overwrite with a provider-less pick.
        set_session_model(key, None, "claude-opus-4".to_string());
        let got = get_session_model(key).unwrap();
        assert_eq!(got.model, "claude-opus-4");
        assert_eq!(got.provider, None);
        clear_session_model(key);
        assert_eq!(get_session_model(key), None);
    }

    #[test]
    fn hydrate_fills_an_empty_slot() {
        // This process-global map may already contain a tombstone for a reused
        // literal key. Use a fresh key so this test exercises a genuinely cold
        // slot while `clear_session_model` can keep its stale-row guard.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let key = format!(
            "test:session:hydrate-cold:{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        assert!(hydrate_session_model(
            &key,
            SessionModelPref {
                provider: Some("anthropic".to_string()),
                model: "claude-opus-5".to_string(),
            }
        ));
        assert_eq!(
            get_session_model(&key).map(|p| p.model),
            Some("claude-opus-5".to_string())
        );
        clear_session_model(&key);
    }

    #[test]
    fn hydrate_never_overwrites_a_live_pick() {
        // Within a live process the map is at least as new as the row. A
        // rehydrate that clobbered it would resurrect the model the user just
        // switched away from, for the width of one store round-trip.
        let key = "test:session:hydrate-live";
        set_session_model(key, None, "picked-just-now".to_string());
        assert!(!hydrate_session_model(
            key,
            SessionModelPref {
                provider: None,
                model: "stale-from-disk".to_string(),
            }
        ));
        assert_eq!(
            get_session_model(key).map(|p| p.model),
            Some("picked-just-now".to_string())
        );
        clear_session_model(key);
    }

    #[test]
    fn distinct_sessions_isolated() {
        set_session_model("test:session:a", None, "model-a".to_string());
        set_session_model("test:session:b", None, "model-b".to_string());
        assert_eq!(
            get_session_model("test:session:a").unwrap().model,
            "model-a"
        );
        assert_eq!(
            get_session_model("test:session:b").unwrap().model,
            "model-b"
        );
        clear_session_model("test:session:a");
        clear_session_model("test:session:b");
    }

    #[test]
    fn generation_is_monotonic_across_update_clear_and_reselect() {
        let key = "test:session:generation-cycle";
        clear_session_model(key);

        let first = update_session_model(
            key,
            Some(SessionModelPref {
                provider: Some("openai".to_string()),
                model: "gpt-5".to_string(),
            }),
        );
        let cleared = update_session_model(key, None);
        let reselected = update_session_model(
            key,
            Some(SessionModelPref {
                provider: None,
                model: "claude-opus-5".to_string(),
            }),
        );

        assert!(first.generation < cleared.generation);
        assert!(cleared.generation < reselected.generation);
        assert_eq!(cleared.pref, None);
        assert_eq!(get_session_model_snapshot(key).pref, reselected.pref);
        clear_session_model(key);
    }

    #[test]
    fn max_generation_refuses_update_without_changing_live_state() {
        let key = "test:session:generation-max";
        let old = SessionModelPref {
            provider: Some("openai".to_string()),
            model: "old-model".to_string(),
        };
        let new = SessionModelPref {
            provider: Some("anthropic".to_string()),
            model: "new-model".to_string(),
        };
        map().write().unwrap().insert(
            key.to_string(),
            SessionModelState {
                pref: Some(old.clone()),
                generation: u64::MAX,
            },
        );

        let update = update_session_model(key, Some(new));

        assert!(!update.accepted);
        assert_eq!(update.generation, u64::MAX);
        assert_eq!(update.pref, Some(old.clone()));
        assert_eq!(get_session_model_snapshot(key).pref, Some(old));
        map().write().unwrap().remove(key);
    }

    #[test]
    fn cold_rehydration_restores_the_durable_generation() {
        let key = "test:session:generation-cold";
        clear_session_model(key);
        let pref = SessionModelPref {
            provider: Some("anthropic".to_string()),
            model: "claude-opus-5".to_string(),
        };

        assert!(hydrate_session_model_at_generation(key, pref.clone(), 41));
        assert_eq!(
            get_session_model_snapshot(key),
            SessionModelSnapshot {
                pref: Some(pref),
                generation: 41,
            }
        );
        clear_session_model(key);
    }

    #[test]
    fn live_rehydration_cannot_overwrite_a_newer_generation() {
        let key = "test:session:generation-live";
        let live = update_session_model(
            key,
            Some(SessionModelPref {
                provider: None,
                model: "picked-just-now".to_string(),
            }),
        );

        assert!(!hydrate_session_model_at_generation(
            key,
            SessionModelPref {
                provider: None,
                model: "stale-from-disk".to_string(),
            },
            live.generation,
        ));
        assert_eq!(
            get_session_model_snapshot(key).pref.unwrap().model,
            "picked-just-now"
        );
        clear_session_model(key);
    }

    #[test]
    fn canonical_session_keys_keep_generations_isolated() {
        let first_key = "agent:main:telegram:dm:user-a";
        let second_key = "agent:main:telegram:dm:user-b";
        clear_session_model(first_key);
        clear_session_model(second_key);

        let first = update_session_model(
            first_key,
            Some(SessionModelPref {
                provider: None,
                model: "model-a".to_string(),
            }),
        );
        let second = update_session_model(
            second_key,
            Some(SessionModelPref {
                provider: None,
                model: "model-b".to_string(),
            }),
        );

        assert_eq!(
            get_session_model_snapshot(first_key).pref.unwrap().model,
            "model-a"
        );
        assert_eq!(
            get_session_model_snapshot(second_key).pref.unwrap().model,
            "model-b"
        );
        assert_ne!(first.pref, second.pref);
        clear_session_model(first_key);
        clear_session_model(second_key);
    }

    /// The variant is the operator-facing severity of this handle going
    /// missing (`FailsOpen` => Error and a non-zero `aleph doctor`;
    /// `IndistinguishableDefault` / `ConsumerDecides` => Warning;
    /// `FailsClosed` => Info), and it is DERIVED from the consumers named on
    /// the static above. Pinned in the module that owns the handle, because
    /// that is the only place a reclassification and a re-read of those
    /// consumers can be made to happen together — the aggregate figure in
    /// FEATURE_LOCATOR cannot tell a reclassification from a new slot.
    /// `census::every_slot_pins_its_own_missing_semantics` requires this by
    /// slot id.
    #[test]
    fn the_pin_sink_slot_pins_its_missing_semantics() {
        assert_eq!(pin_sink_slot().id(), "providers/session-pin-sink");
        assert!(
            matches!(pin_sink_slot().missing(), MissingSemantics::FailsClosed),
            "`providers/session-pin-sink` is classified FailsClosed from its consumers; changing that \
             means re-reading them, not re-typing this line"
        );
    }

    /// See the sibling pin above.
    #[test]
    fn the_pinnable_set_slot_pins_its_missing_semantics() {
        assert_eq!(pinnable_providers_slot().id(), "providers/pinnable-set");
        assert!(
            matches!(
                pinnable_providers_slot().missing(),
                MissingSemantics::FailsClosed
            ),
            "`providers/pinnable-set` is classified FailsClosed from its consumers; changing that \
             means re-reading them, not re-typing this line"
        );
    }
}

#[cfg(test)]
#[test]
fn selectable_slot_rejects_a_prepared_snapshot_from_an_older_publication() {
    fn snapshot() -> std::sync::Arc<SelectableModelsSnapshot> {
        std::sync::Arc::new(SelectableModelsSnapshot::from_config(
            &crate::config::Config::default(),
            Default::default(),
            &Default::default(),
            |_| false,
        ))
    }
    let earlier = snapshot();
    let slot = RwLock::new(earlier.clone());
    let published = snapshot();
    assert!(replace_selectable_if_unchanged(
        &slot,
        &earlier,
        published.clone()
    ));
    assert!(!replace_selectable_if_unchanged(
        &slot,
        &earlier,
        snapshot()
    ));
    assert!(std::sync::Arc::ptr_eq(&slot.read().unwrap(), &published));
}
